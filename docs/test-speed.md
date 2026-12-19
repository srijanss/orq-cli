# Test speed

How long orq-cli's gate takes, and where the time goes. The gate is two commands:

```
cargo nextest run --workspace --no-fail-fast --no-tests=pass
cargo test --workspace --doc
```

Goal for the work that follows: the same tests with the same results, in a few minutes.

## Where these numbers come from

Measured on 2026-12-10 with `scripts/test-speed.sh gate` and `scripts/test-speed.sh web`, in a fresh worktree of
`main` at orq-cli 0.88.8 (`target/` empty, so the build is a cold one, as in a run worktree). The machine: 4 CPUs,
load 0.68 when the gate started, with no other run, build or queue going. The load rose to about 6 during the test
run; that is the tests themselves on 4 CPUs. The shell did not set `CARGO_INCREMENTAL` (see [5. Build](#5-build) for
the same build with it set to 0). All 5,786 tests passed and 8 were skipped.

```
scripts/test-speed.sh gate            # both gate commands, timed; per binary and the 50 slowest
scripts/test-speed.sh report <file>   # the same tables from a JUnit file or a gate.log
scripts/test-speed.sh web             # one web test: node start, jsdom + bundle, scenario
scripts/test-speed.sh sccache         # sccache statistics around a second worktree's build
```

`gate` keeps its JUnit file at `target/test-speed-junit.xml`; `report` on it reprints the tables below.

## 1. Wall time

| step | time |
|---|---:|
| nextest: build, up to the first test (cold `target/`, warm sccache) | 172 s (2 min 52 s) |
| nextest: test run | 793 s (13 min 13 s) |
| doc tests: build and run | 1.4 s (0 doc tests in each of the 8 library crates) |
| **total** | **about 16 min** |

The tests add up to 3,169 s on 4 CPUs, so the test run is bound by total test time: cutting it is what makes the gate
faster. No single test bounds the run (the slowest takes 43 s).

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

Time per binary, from the JUnit file, the 25 with the most test time ("summed" adds up the tests' own times;
"wall" runs from the binary's first test starting to its last ending, with other binaries' tests running beside it):

| binary | tests | summed s | wall s |
|---|---:|---:|---:|
| orq-remote::web | 1338 | 1268.1 | 320.1 |
| orq-remote::api | 538 | 408.9 | 104.3 |
| orq-cli::run_command | 89 | 104.4 | 27.5 |
| orq-cli::run_resume_answer_after_ci_failure | 8 | 67.6 | 36.1 |
| orq-orchestrator::implement_exit_marker | 27 | 62.5 | 34.1 |
| orq-cli::ci_fix_failure_log_has_job_logs | 7 | 43.8 | 31.6 |
| orq-cli::run_interactive_terminal | 20 | 40.7 | 17.1 |
| orq-orchestrator::design_capture | 23 | 34.7 | 15.5 |
| orq-cli::run_delivery_mode | 25 | 26.2 | 8.2 |
| orq-test-support::sandboxed_orq | 8 | 22.9 | 11.0 |
| orq-cli::resume_command | 16 | 22.6 | 6.8 |
| orq-orchestrator::gate_stage | 37 | 21.8 | 7.2 |
| orq-remote::ask_orq_propose_mcp_sync | 18 | 20.6 | 8.0 |
| orq-cli::rebase_conflict_resume | 15 | 20.2 | 5.9 |
| orq-remote::project_run_queue | 23 | 19.8 | 6.6 |
| orq-cli::run_resume_side_effects | 9 | 19.6 | 12.6 |
| orq-cli::feature_effort_model | 14 | 19.1 | 11.5 |
| orq-cli::review_refresh_cli | 12 | 18.8 | 6.5 |
| orq-test-support::nextest_retries | 3 | 18.7 | 9.4 |
| orq-cli::mvp2_acceptance | 8 | 17.2 | 4.9 |
| orq-git::fetch_times_out | 6 | 16.3 | 10.1 |
| orq-cli::run_resume_agent_marked_feature | 14 | 16.1 | 5.3 |
| orq-cli::bin/orq | 109 | 15.9 | 4.4 |
| orq-orchestrator::ci_failing_job_logs | 24 | 15.4 | 5.0 |
| orq-cli::design_group_member_gate | 6 | 15.2 | 6.2 |

The other 511 binaries add up to 810 s.

## 3. The 50 slowest tests

The 50 picked out of an earlier gate log, with their times from this measurement, re-sorted. Times are under the
load of the other tests running beside them. 4 tests in this run's own 50 slowest, each about 5 s, are not in
the table; `report` on the JUnit file gives the exact 50.

"(name)" marks a cause guessed from the test's name; the others come from its code. "orq process" means the test
starts the built `orq` binary, often several times.

| # | s | binary | test | what makes it slow |
|---:|---:|---|---|---|
| 1 | 42.7 | orq-remote::api | queue_run_actions::a_failed_queued_accept_pauses_the_queue_before_anything_starts_fifty_times_over | repeats its scenario 50 times, polling with sleeps |
| 2 | 36.6 | orq-remote::api | projects_todo::a_value_over_a_limit_is_refused_with_the_reason_and_nothing_is_written | adds 499 items over HTTP to reach the 500-item limit |
| 3 | 34.8 | orq-cli::run_resume_answer_after_ci_failure | an_answered_resume_whose_ci_cannot_be_read_says_that_the_answer_reached_no_session | orq processes: a run to failed CI, then a resume |
| 4 | 31.6 | orq-cli::ci_fix_failure_log_has_job_logs | a_ci_that_passes_fetches_no_job_log | orq process: a whole run against a fake forge |
| 5 | 28.6 | orq-orchestrator::implement_exit_marker | tasks_repeated_across_many_sessions_are_listed_once_in_first_recorded_order | records 2,000 events one at a time |
| 6 | 16.0 | orq-remote::api | projects_event_stream::a_quiet_stream_sends_a_keepalive_line_and_then_the_next_event | server start, then waits for the keepalive line |
| 7 | 15.2 | orq-orchestrator::design_capture | a_browser_that_never_answers_blocks_soon_and_it_and_the_server_are_stopped | waits out the browser deadline (name) |
| 8 | 14.1 | orq-core::passkey_store | a_store_cannot_grow_past_the_size_it_can_be_read_back_at | adds 4 KB keys, up to 400, until the store reaches 1 MiB |
| 9 | 12.1 | orq-remote::web | web_push_dispatch::serve_pushes_its_restart_once_then_keeps_pushing_what_runs_record_until_its_rounds_stop | server start and push rounds (name) |
| 10 | 10.8 | orq-test-support::sandboxed_orq | a_leaking_start_fails_even_when_the_checkout_is_inside_the_temp_dir | orq process |
| 11 | 10.8 | orq-core::review_inbox_latest | many_runs_each_show_their_newest_report_once_in_first_seen_order | saves 80 reports one at a time |
| 12 | 10.6 | orq-remote::web | web_push_dispatch::a_push_endpoint_that_hangs_does_not_delay_the_runs_events_and_is_given_up_after_ten_seconds | waits out a 10 s timeout |
| 13 | 10.5 | orq-cli::run_resume_side_effects | a_resume_for_the_web_while_herdr_is_running_runs_in_the_foreground_of_a_herdr_pane | orq processes (name) |
| 14 | 10.2 | orq-cli::feature_effort_flags | a_pi_model_is_refused_when_pi_cannot_list_its_models_and_nothing_is_written | one case is a fake `pi` that hangs until orq gives up |
| 15 | 10.1 | orq-git::fetch_times_out | test_a_limit_of_zero_or_nonsense_is_not_a_limit_that_cuts_the_fetch_short | five fetches through a fake ssh that sleeps 1 s |
| 16 | 10.0 | orq-cli::run_in_herdr | a_run_started_for_the_web_while_herdr_is_running_runs_in_the_foreground_of_a_herdr_pane | orq processes (name) |
| 17 | 9.8 | orq-remote::web | web_long_words_layout::the_run_detail_page_and_each_of_its_confirms_fit_a_phone | starts headless Chromium for each page measured |
| 18 | 9.4 | orq-test-support::nextest_retries | a_test_that_fails_both_attempts_fails_the_run_after_exactly_two_attempts | runs nextest inside the test |
| 19 | 9.3 | orq-test-support::nextest_retries | orq_nextest_config_retries_a_failing_test_once_and_reports_it_flaky | runs nextest inside the test |
| 20 | 8.7 | orq-test-support::sandboxed_orq | a_leaking_start_fails_naming_the_real_folder_and_writes_nothing_there | orq process |
| 21 | 8.7 | orq-remote::web | web_push_dispatch::a_queue_pausing_on_a_failure_or_a_review_and_a_queue_running_out_each_send_one_push | server start and push rounds (name) |
| 22 | 7.3 | orq-remote::web | web_ask_orq_layout::the_tools_menu_the_run_picker_and_an_action_form_fit_between_the_head_and_the_composer_and_scroll_inside | headless Chromium |
| 23 | 7.3 | orq-orchestrator::implement_log_progress | output_from_a_descendant_that_escaped_the_session_is_not_written_after_the_stage_ends | fixed 5 s sleep |
| 24 | 7.1 | orq-cli::run_interactive_terminal | the_terminal_driver_fails_and_ends_orq_when_orq_has_not_exited_by_its_deadline | orq process, waits out a deadline (name) |
| 25 | 7.0 | orq-remote::api | projects_run_logs::a_log_over_the_read_cap_shows_its_readable_prefix_marked_truncated_with_secrets_and_odd_bytes_handled | a log larger than the read cap (name) |
| 26 | 7.0 | orq-remote::ask_orq_tools | reviews_waiting_lists_every_waiting_review_however_many_and_no_finished_one | seeds many reviews (name) |
| 27 | 6.9 | orq-remote::web | web_push_dispatch::a_review_that_is_ready_or_stale_after_a_push_and_an_mr_merged_each_send_their_kind_once | server start and push rounds (name) |
| 28 | 6.8 | orq-remote::web | web_report_detail::only_a_safe_https_link_is_offered_and_it_opens_without_opener_or_referrer | not obvious |
| 29 | 6.8 | orq-orchestrator::implement_exit_marker | terminal_session_descendants_do_not_outlive_a_closed_or_exited_session | two fixed 3 s sleeps |
| 30 | 6.7 | orq-cli::run_resume_answer_after_ci_failure | a_run_that_ended_with_ci_still_failing_resumed_with_an_answer_starts_a_ci_fix_session_whose_failure_log_starts_with_the_answer | orq processes (name) |
| 31 | 6.6 | orq-core::todo_store | the_list_holds_at_most_500_items | adds 500 items one at a time |
| 32 | 6.6 | orq-cli::run_resume_answer_after_ci_failure | the_answered_resume_has_a_fresh_set_of_fix_attempts_and_each_fix_session_gets_the_answer | orq processes (name) |
| 33 | 6.4 | orq-cli::run_resume_answer_after_ci_failure | the_same_run_resumed_without_an_answer_goes_on_as_before_with_no_answer_in_a_failure_log | orq processes (name) |
| 34 | 5.8 | orq-remote::web | web_run_timeline::a_run_page_shows_its_delivery_mode_and_a_delivered_runs_ending | not obvious |
| 35 | 5.7 | orq-remote::web | web_push_dispatch::many_pushes_to_a_hanging_endpoint_wait_on_a_few_sends_at_a_time_and_a_burst_to_a_healthy_one_all_arrive | waits on a hanging endpoint (name) |
| 36 | 5.6 | orq-cli::run_command | claude_push_stays_off_when_turned_off_or_remote_control_is_off_and_follows_notify_on | orq processes (name) |
| 37 | 5.5 | orq-remote::web | web_untrusted_text::a_review_report_is_literal_and_only_plain_https_links_are_offered | not obvious |
| 38 | 5.4 | orq-remote::api | ask_orq_api::the_stream_sends_a_chats_items_as_the_reply_is_written_and_only_to_a_passkey_session | server start, streamed reply (name) |
| 39 | 5.3 | orq-orchestrator::run_store | a_duplicate_release_never_frees_the_next_owners_lock | 200 rounds of racing threads |
| 40 | 5.3 | orq-cli::run_refuses_frontend_without_design | a_pi_listing_that_never_ends_is_bounded_and_refused | fake `pi` sleeps; waits out orq's timeout |
| 41 | 5.3 | orq-remote::web | web_project_settings_design_agents::a_pi_whose_descendant_keeps_its_output_open_is_given_up_on_and_the_descendant_is_stopped | waits out a `pi` timeout (name) |
| 42 | 5.3 | orq-remote::web | web_queue_actions_design::a_resume_the_server_refuses_or_never_answers_keeps_the_queue_paused_and_asks_again_on_retry | not obvious |
| 43 | 5.2 | orq-remote::web | web_project_settings_design_agents::a_pi_that_hangs_says_too_much_or_fails_after_a_good_table_is_refused_in_bounded_time_and_nothing_is_saved | waits out a `pi` timeout (name) |
| 44 | 5.2 | orq-cli::feature_effort_model | with_a_pi_implementer_a_run_is_refused_before_any_session_when_pi_cannot_list_its_models | one case is a fake `pi` that hangs until orq gives up |
| 45 | 5.1 | orq-features::archive | archiving_waits_for_the_ledger_lock_and_writes_nothing_when_it_stays_held | waits out the lock timeout (name) |
| 46 | 5.1 | orq-remote::api | action_body_transport::a_body_that_never_finishes_arriving_is_refused_after_a_short_deadline | waits out the request deadline (name) |
| 47 | 4.7 | orq-cli::mvp2_acceptance | a_green_pipeline_on_gitlab_ends_at_review_ready_and_a_red_one_fails_the_run | orq processes: two runs (name) |
| 48 | 4.5 | orq-cli::run_interactive_terminal | a_red_ci_opens_its_fix_session_on_the_terminal_then_pushes_the_fix_and_waits_again | orq processes (name) |
| 49 | 3.9 | orq-cli::run_interactive_terminal | a_red_gate_opens_its_fix_session_on_the_terminal_and_closes_it_when_the_session_says_it_is_done | orq processes (name) |
| 50 | 3.3 | orq-test-support::sandboxed_orq | the_helper_keeps_orq_data_inside_the_temp_home | orq process (name) |

### Before and after

The rows above over 5 s (1 to 46), measured again before and after `slowest-tests-wait-on-events`. `#` is the row
above. These numbers do not compare with the `s` column: they come from `cargo test`, one binary at a time, on the
same 4 CPUs, timed by a temporary probe from a test's first scratch directory to its end. The probe recorded only
times of 2.5 s or more, so `< 2.5` means the test fell under that. A range is the spread over several runs.

Where a test got shorter by a shorter wait, the wait is an `ORQ_TEST_*_MS` variable read through
`orq_core::test_timing::shortened`, which can only make the production value shorter. The test that sets one runs
alone in its own process, or sets it on the `orq` process it starts.

| # | before s | after s | what changed, or why it stays |
|---:|---:|---:|---|
| 1 | 65.8 | 11.3–12.4 | 10 lanes of 5 rounds side by side (was 50 rounds in a row, hence the new name). What is left is writes to disk and git |
| 2 | 52.0 | < 2.5 | 498 of the items are inserted in one statement; the requests that meet the limit still go over HTTP |
| 3 | 34.5–36.3 | 5.3–6.1 | shorter CI poll interval. What is left is two `orq` runs |
| 4 | 31.9 | < 2.5 | shorter CI poll interval |
| 5 | 27.0 | < 2.5 | the 2,000 events are written in one go |
| 6 | 16.1 | < 2.5 | shorter keepalive; the 25 s bound on the real one is checked at compile time |
| 7 | 15.2 | 5.6–5.8 | shorter wait for Chromium's first answer. What is left is starting a real browser and server, and stopping them |
| 8 | 9.9 | < 2.5 | 230 keys are copied into the store file first; the store still has to refuse the one that goes past its size |
| 9 | 12.2 | < 2.5 | waits for the push sender to have nothing in flight instead of sleeping |
| 10 | not measured: the session that wrote this could not run `cargo nextest run`, `cargo test` of a checked-out older commit or any script | not measured: same reason | the time is `cargo build -p orq-cli --bin orq`, which the helper runs once per test process so no stale binary is tested. Under nextest every test is its own process |
| 11 | 4.4 | 4.3–4.8 | unchanged: the 80 saves are durable writes, and their order is what is checked |
| 12 | 10.6 | 3.6–3.9 | shorter send timeout; that the real one is 10 s is checked at compile time |
| 13 | 10.7 | < 2.5 | shorter wait for the detached run to register |
| 14 | 10.2 | 3.2–3.3 | shorter wait for `pi` to list its models |
| 15 | 10.2 | < 2.5 | the fake `ssh` sleeps 0.2 s instead of 1 s |
| 16 | 10.0 | < 2.5 | shorter wait for the detached run to register |
| 17 | 20.9 | not measured: as row 10 | one headless Chromium start per page measured. Loading the pages side by side was tried: other layout tests then took about twice as long |
| 18 | not measured: as row 10 | not measured: as row 10 | runs `cargo nextest run`, which is what it checks |
| 19 | not measured: as row 10 | not measured: as row 10 | the same |
| 20 | not measured: as row 10 | not measured: as row 10 | as row 10 |
| 21 | 9.3 | 3.8–4.0 | waits for the push sender instead of sleeping |
| 22 | 11.6 | not measured: as row 10 | as row 17 |
| 23 | 7.2 | < 2.5 | waits for the descendant to say it has left the session, and then for what it says |
| 24 | 7.2 | 4.2–4.4 | the driver's grace period is no longer than its deadline |
| 25 | 8.7 | 7.6 | unchanged: it needs a log over the 8 MiB read cap, redacted by an unoptimised build |
| 26 | 4.9 | < 2.5 | the reviews are seeded in one transaction |
| 27 | 6.9 | < 2.5 | waits for the push sender instead of sleeping |
| 28 | not measured: as row 10 | not measured: as row 10 | no sleep or timeout to wait out: each scenario starts node, jsdom and the bundle (section 4, `web-tests-share-node-harness`) |
| 29 | 7.2 | < 2.5 | waits for the descendants to be killed instead of sleeping 3 s twice |
| 30 | 6.5–8.6 | 7.2–9.1 | no change beyond the load: the time is the `orq` runs themselves, with no CI wait to shorten |
| 31 | 6.0 | < 2.5 | 499 of the items are inserted in one statement |
| 32 | 5.7–8.1 | 6.5–8.5 | as row 30 |
| 33 | 5.2–7.6 | 6.0–8.0 | as row 30 |
| 34 | not measured: as row 10 | not measured: as row 10 | as row 28 |
| 35 | 5.8 | 4.8–5.9 | no real change: many pushes against a hanging endpoint, and a fixed 0.5 s to see that no more sends start |
| 36 | 7.5 | 2.7–3.0 | its three cases run side by side |
| 37 | not measured: as row 10 | not measured: as row 10 | as row 28 |
| 38 | 6.8 | < 2.5 | reads the stream until the expected items arrive instead of for a fixed time |
| 39 | 5.3 | < 2.5 | 8 lanes of 25 rounds side by side, each with its own folder |
| 40 | 5.3 | < 2.5 | shorter wait for `pi` to list its models |
| 41 | 5.3 | 3.2–3.4 | shorter wait for `pi`; the rest is the server and the page |
| 42 | not measured: as row 10 | not measured: as row 10 | as row 28 |
| 43 | 5.3 | 3.3–3.4 | as row 41 |
| 44 | 5.2 | < 2.5 | shorter wait for `pi` to list its models |
| 45 | 5.1 | < 2.5 | shorter wait for the ledger lock |
| 46 | 5.1 | < 2.5 | shorter deadline for the request body; that the real one is under 10 s is checked at compile time |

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

Measured (median of 11 runs of the real harness, a scenario with one reply and no steps, load about 6 right after
the gate):

| phase | ms |
|---|---:|
| node start | 14 |
| jsdom and bundle (loading jsdom, building the page, evaluating `app.react.js`) | 304 |
| scenario (first render and the fixed waits) | 74 |
| whole harness, timed from outside | 404 |

`orq-remote::web` is 40% of all test time: 1,338 tests, 1,268 s summed, 320 s wall. A web test averages 0.95 s,
more than two harness starts, and about three quarters of each start is jsdom and the bundle. Starting node once and
reusing the loaded jsdom and bundle for many scenarios (`web-tests-share-node-harness`) is the largest saving
available: at about 0.1 s per scenario, roughly 1,100 s of the 3,169 s.

The phases are marked on node's own clock: "node start" ends where the harness is about to load, "jsdom and bundle"
ends when the bundle has been evaluated, and "scenario" ends when the process exits.

### One harness server per run (chosen, 2026-12-11)

Of the two options in `web-tests-share-node-harness`, a long-lived harness server (a) was chosen over a per-file
runner (b): (a) keeps all 1,338 tests, their names and their Rust assertions as they are, so a failure still names
the one scenario that failed, while (b) would have moved every scenario out of Rust.

- `tests/web_deps/mod.rs` is the only place the tests start node: `web_deps::react_harness(bundle, scenario)` for a
  page scenario, and `web_deps::node()` for the other node scripts (the build, the service worker, the shell
  scripts). `react_harness` returns the same `std::process::Output` the old `node web_react_harness.mjs bundle
  scenario` gave, so the tests read stdout, stderr and the status as before.
- nextest runs every test in its own process, so the server is shared through a directory: the setup script
  `orq-web-harness` in `.config/nextest.toml` makes one private directory per run (`$TMPDIR/orq-web-harness-*`, mode
  0700) and passes it as `ORQ_WEB_HARNESS_DIR`; it also removes the directories earlier runs left once their server
  has gone. Under `cargo test`, which runs a binary in one process, each binary uses a directory in its own
  `process_temp_dir()`. The client refuses a directory that is not this user's or that others can enter.
- The first test that finds no server takes an `flock` on that directory and starts
  `node tests/web_react_harness.mjs --serve <dir>` in its own process group, so it outlives that test and stopping
  one test does not stop it. The server listens on `<dir>/server.sock` and stops itself after 30 s without a
  request, removing the socket first. Its own errors go to a log in the starting test's `process_temp_dir()`.
- The server keeps up to 8 worker threads. Each scenario runs in a new jsdom window with its own fetch mocks, storage
  and console, so no scenario sees another's state. What is shared is only the loaded jsdom module and the bundle
  compiled once (`vm.Script`, compiled again when the file changes). A worker whose scenario failed is replaced, and
  so is one after 200 scenarios; a scenario still running after 150 s fails.
- Scenarios wait in turn for a free worker, and the 150 s start when a worker takes one, so a slow scenario does not
  use up the time of those queued behind it; a scenario whose test went away while it waited is dropped.
- nextest stops a test after 180 s (`slow-timeout` 60 s × 3), queue time included. So a test waits at most 20 s
  for a worker (`QUEUE_LIMIT`); then it closes its connection, which takes the scenario out of the queue, and runs
  the scenario in a node of its own, as when the socket path is too long. After `accepted` it waits at most 155 s
  (`ANSWER_LIMIT`; the server fails a scenario at 150 s), so queue and answer together stay within 180 s.
  `web/web_harness_server.rs` checks the limits against the deadline and the client's fallback against a server
  that never accepts.
- Failures are never silent: the server answers `accepted` when a worker takes the scenario. When no server answers, the test
  starts one (twice at most); when the server stops after `accepted` without an answer, or the server cannot start,
  `react_harness` returns an error with the reason and the server's log, and the test fails. A page error fails the
  scenario with the error on stderr and nothing on stdout, as before. `web_deps::ready()` is unchanged: without node
  or the `web-src` dependencies the web tests still skip.
- A socket path of 100 bytes or more (a long `TMPDIR`) falls back to one node per scenario, the old way.

What changed: node start and the bundle's load (jsdom, compile) are now paid once per server, not once per test. The
"jsdom and bundle" row of the table above is therefore the cost of the old one-node-per-scenario run, and the
per-test split of that table (node start 14 ms, jsdom and bundle 304 ms, scenario 74 ms) was taken before the
server. It is not re-measured here (see below); a test through the server pays roughly the scenario phase plus a
socket round trip.

`scripts/test-speed.sh web` now marks "jsdom and bundle" where the harness evaluates the bundle: it wraps
`vm.Script.prototype.runInContext`, which `web_react_harness.mjs` calls, instead of `page.eval`, which it no longer
calls (that left the mark undefined and the phases NaN). It measures the one-node-per-scenario run (`node
web_react_harness.mjs <bundle> <scenario>`), the fallback of a long `TMPDIR`. It does not measure the harness
server, whose per-scenario time is the scenario phase alone.

**Not re-measured in this session.** The session that wrote this could not run `scripts/test-speed.sh` (a script,
`node` and `cargo nextest run` were all refused), so there is no new `web` result and no `gate` wall time. Run
`scripts/test-speed.sh web` and `scripts/test-speed.sh gate` and put the result here.

From the gate.log of `run-1796955590-1064197-1` (the run that added the harness server), through
`scripts/test-speed.sh report` (nextest, 4 CPUs, other load not recorded). The log shows the `orq-web-harness`
setup script ran (SETUP PASS):

| | before (this doc, 2026-12-10) | after (that gate.log) | wall time |
|---|---:|---:|---:|
| nextest test run (Summary line) | 793 s | 696 s | - |
| all tests summed | 3,169 s | 2,779 s | - |
| orq-remote::web summed | 1,268 s | 752 s | - |

The wall-time column is "-": a log has no time stamps per test, so it gives no per-binary wall time, and
`scripts/test-speed.sh gate` (which keeps a JUnit file) was not run in this session. With 752 s summed on 4 CPUs,
`orq-remote::web` cannot be under about 190 s of wall time. **The goal of `orq-remote::web` well under a minute of
wall time is not met**: it is at least three times off, and 752 s summed against a minute on 4 CPUs (240 s of CPU)
means the summed time would have to drop by about two thirds more.

Measured separately through the project's test runner (`run_tests`, same machine, one run each, build included):
`-p orq-remote --test web --test api --test ask_orq_tools_menu --test ask_orq_action_forms`, 3,267 tests, took
929 s before and 522 s after; the `web` binary alone (1,350 tests) took 231 s. These are not the nextest wall times
of the tables above.

### What is left

Between 752 s summed and the goal, the report's slowest web tests are the headless Chromium layout tests
(`web_long_words_layout`, `web_ask_orq_layout`: one browser start per page measured) and the push rounds with real
timeouts (`web_push_dispatch`: server start, a hanging endpoint, a fixed 0.5 s to see that no more sends start). A
re-run of `report` on a JUnit file will give the new top 50; the rows above name the causes known from the code. No
feature is drafted for them here.

## 5. Build

| question | answer |
|---|---|
| debug settings | `debug = "line-tables-only"` for workspace crates, `debug = false` for dependencies (`Cargo.toml`, and again in `~/.cargo/config.toml`) |
| compiler cache and linker | `sccache` as `rustc-wrapper`, `mold` as linker on aarch64 (`~/.cargo/config.toml`) |
| size of `target/` after the gate | 13 GB, of which 2.9 GB `debug/incremental` (`CARGO_INCREMENTAL` unset) |
| sccache in the gate's build | 807 compile requests: 131 hits, 10 misses (93% of what it can cache), **663 not cacheable** |

The same `cargo build --workspace --tests` twice from an empty `target/` with `CARGO_INCREMENTAL=0` (sccache
statistics zeroed before each):

| build | time | hits | misses | not cacheable | `target/` |
|---|---:|---:|---:|---:|---:|
| first | 126 s | 111 | 14 | 559 | 9.4 GB |
| second (everything cacheable is in the cache) | 81 s | 125 | 0 | 559 | 9.4 GB |

What this shows:
- `CARGO_INCREMENTAL=0` saves the 2.9 GB of incremental output and some build time. orq's VM-local `.orq/run.toml`
  sets it for runs (`[env]`), so run worktrees already build this way.
- sccache already works across worktrees: the gate's build, in a new worktree with an empty `target/`, got 131 hits
  from earlier builds in other worktrees, and every cacheable compile of the second build above was a hit.
- The 559 calls sccache cannot cache are, in the main, the test binaries: each file under a crate's `tests/` is its
  own binary (536 in all), and sccache does not cache a compile that links an executable. They are what is left of
  the 81 s, and every one is linked separately. Fewer test binaries (one per crate, with the files as modules, as
  `orq-remote::web` already is) would cut both the build and the size of `target/`.

### One test binary for orq-core (pilot, 2026-12-11)

orq-core's files under `tests/` are now modules of one test binary, `crates/orq-core/tests/core/main.rs`, with
`tests/passkey_support/` declared once in it. nextest names its tests `orq-core::core <file>::<test>`: the rows of
section 3 that name `orq-core::passkey_store`, `orq-core::review_inbox_latest` and `orq-core::todo_store` are now
`orq-core::core passkey_store::…` and so on. `tests/redact_memory.rs` stays its own binary: it installs a counting
`#[global_allocator]`, which would count every test of the merged binary and, under `cargo test`, the allocations of
the tests running beside it. Two tests that rerun one of their own tests in a child of the binary name it by its
module path now (`test_timing::…`, `remote_launch_failure_log::…`). The same 1,306 tests pass before and after.

Measured with `cargo build -p orq-core --tests --config build.incremental=false`, each time into a new, empty
`--target-dir`, twice before the change and twice after, on the 4-CPU VM, without sccache statistics. The pilot
measured orq-core alone, not `--workspace`: four empty workspace builds need about 38 GB and the disk had 35 GB free,
and that session could not remove a `target/` or zero and read sccache's statistics (`sccache` is not a command it
may run). The workspace effect is not measured; the orq-core numbers below are all there is, and they are not
evidence that a workspace build changes by the same amount.

orq-core-only measurements:

| build | orq-core test binaries | time | `target/` | load (1 min) |
|---|---:|---:|---:|---|
| before, first | 136 (135 files + unit tests) | 73 s | 2.6 GB | 3.6 at the start |
| before, second (cached) | 136 | 65 s | 2.6 GB | not read |
| after, first | 3 (`core`, `redact_memory`, unit tests) | 49 s | 245 MB | 9.9 when it ended |
| after, second (cached) | 3 | 30 s | 245 MB | 8.9 when it ended |

In the workspace that is 534 integration-test binaries before (532 files under `tests/` plus `orq-remote`'s `web` and
`api`) and 401 after. The after builds ran under more than twice the load, so the time saved is, if anything, larger
than shown: about 35 s and 2.35 GB, some 17 MB of `target/` and a quarter of a second of linking per binary.

### One test binary for orq-orchestrator (2026-12-18)

orq-orchestrator's files under `tests/` are now modules of one test binary,
`crates/orq-orchestrator/tests/orchestrator/main.rs` (`--test orchestrator`): 110 of the 121 files. nextest names its
tests `orq-orchestrator::orchestrator <file>::<test>`, so the rows of sections 2 and 3 that name
`orq-orchestrator::<file>` are now `orq-orchestrator::orchestrator <file>::…`. Eleven files stay their own binaries,
each named with its reason in main.rs, because each sets an environment variable in its own process, which under
`cargo test`'s threads would race with the tests beside it: six put a fake `git` first on `PATH`
(`discard_branch_inspected_before_removal`, `discard_merge_check_git_fails`, `discard_merge_check_rev_parse_fails`,
`discard_status_scans`, `review_escalation_git_calls`, `worktree_cleanup_ls_tree_fails`), and `notify`, `push_stage`
(`GIT_SSH_COMMAND`), `review_request` (`GH_TOKEN` and others), `start_limits` (`ORQ_TEST_FREE_DISK_BYTES`) and
`worktree_step_env` (`CARGO_HOME`) set theirs. The tests that rerun one of their own tests in a child of the binary
(`stopped_owner_ends_children`, `design_capture`, `terminal_handback`, `run_settings` and, through
`in_own_process_with_env`, `accept_environment` and `design_capture`) name it by its module path now, and
`design_issue_needs_file`'s `include_str!` paths gained one `../`. `crates/orq-test-support/tests/
one_test_binary_per_crate.rs` fails when a new `.rs` file sits directly under the `tests/` of orq-core, orq-remote or
orq-orchestrator without being on that crate's list of files that stay separate (orq-remote's list also held twelve
files added after its merge that were not yet modules of `api/main.rs`; they are now, see the last section).

Test counts, `run_tests` on `-p orq-orchestrator` (unit and integration tests, as `cargo test` runs them): 3,034 passed,
0 failed before and 3,034 passed, 0 failed after. No test was changed, removed or skipped beyond the paths above.
(`cargo nextest list` is blocked in the sessions that made this change, so the counts are `cargo test`'s.)

Measured as for orq-core: `cargo build -p orq-orchestrator --tests --config build.incremental=false` into a new, empty
`--target-dir`, twice before the change and twice after, on the 4-CPU VM, without sccache statistics (the dependencies
came from sccache in all four, since the machine had built them before). The measurement target dirs were not removed
by that session (it may not run `rm` or `cargo clean`); see the note at the end of this section.

| build | orq-orchestrator test binaries | time | `target/` | load (1 min) |
|---|---:|---:|---:|---|
| before, first | 122 (121 files + unit tests) | 28.8 s | 2.8 GB | 3.9 when it ended |
| before, second | 122 | 28.3 s | 2.8 GB | 5.7 when it ended |
| after, first | 13 (`orchestrator`, 11 separate files, unit tests) | 21.1 s | 551 MB | 3.4 when it ended |
| after, second | 13 | 22.0 s | 551 MB | 2.2 when it ended |

That is about 7 s (a quarter) of build time and 2.2 GB of `target/` less for this crate, some 19 MB and 60 ms per
binary removed. The after builds ran under no more load than the before builds. Both builds were mostly cached
dependencies, so the share saved is smaller than for a cold build.

The measurement target dirs `/tmp/orq-orch-measure-before-1`, `-before-2`, `-after-1` and `-after-2` are left for a
person to remove (`rm -rf`).

### One test binary for orq-cli (2026-12-19)

orq-cli's files under `tests/` are now modules of one test binary, `crates/orq-cli/tests/cli/main.rs`
(`--test cli`): all 119 of them. nextest names its tests `orq-cli::cli <file>::<test>`, so the rows of sections 2 and 3
that name `orq-cli::<file>` are now `orq-cli::cli <file>::…`. No file stays its own binary: none sets or removes an
environment variable in its own process (`set_var` / `remove_var`), none installs a `#[global_allocator]`, and none
depends on being alone in its process (the variables some tests need are set on a child `Command`, and
`project_setup_new_file_modes` and `storage_maintenance` change umask and rlimit only in a `pre_exec` of the child).
The two tests that rerun themselves in a child of the binary through `in_own_process_with_env`
(`feature_effort_model::with_a_pi_implementer_a_run_is_refused_before_any_session_when_pi_cannot_list_its_models` and
`run_delivery_mode::merging_detached_in_herdr_from_inside_a_herdr_pane_never_reaches_that_herdr_and_still_merges`) name
themselves by module path now, and the selector strings in `tdd_edit_guard`'s fixtures name `--test cli`. Scratch
directories are `process_temp_dir()` joined with a name per test, and the only two prefixes two files shared
(`orq-reviewer-switch-`, `orq-run-stop-`) are used with different tags, so the files do not collide in one process.
CLAUDE.md names `crates/orq-cli/tests/cli/remote_docs.rs` and `crates/orq-cli/tests/cli/feature_kind.rs` now (and
`claude_md_rules.rs` and `web_source.rs` in orq-test-support read those paths). `crates/orq-test-support/tests/
one_test_binary_per_crate.rs` covers orq-cli with an empty list of files that stay separate.

Test counts, `run_tests` on `-p orq-cli` (unit and integration tests, as `cargo test` runs them): 1,069 passed, 0 failed
before and 1,069 passed, 0 failed after. (Inside a refactor feature `run_tests` reported 2,138 both times, exactly
twice 1,069: the check run over `-p orq-cli -p orq-test-support` after the change reports 1,157 passed, which is 1,069
plus orq-test-support's 88, so the feature runs counted each test twice. The before and after counts agree either way.)
No test was changed, removed or skipped beyond the names and paths above. (`cargo nextest list` is blocked in the
sessions that made this change, so the counts are `cargo test`'s.)

Measured as for orq-core: `cargo build -p orq-cli --tests --config build.incremental=false` into a new, empty
`--target-dir`, twice before the change and twice after, on the 4-CPU VM, without sccache statistics (the dependencies
came from sccache in all four, since the machine had built them before).

| build | orq-cli test binaries | time | `target/` | load (1 min) |
|---|---:|---:|---:|---|
| before, first | 120 (119 files + the unit tests of `orq`) | 36.5 s | 2.3 GB | 5.1 when it ended |
| before, second | 120 | 36.3 s | 2.3 GB | 7.0 when it ended |
| after, first | 2 (`cli`, the unit tests of `orq`) | 24.0 s | 556 MB | 4.6 when it ended |
| after, second | 2 | 24.3 s | 556 MB | 4.2 when it ended |

That is about 12 s (a third) of build time and 1.7 GB of `target/` less for this crate, some 15 MB and 100 ms per
binary removed. The after builds ran under less load than the before builds. Both builds were mostly cached
dependencies, so the share saved is smaller than for a cold build.

The measurement target dirs `/tmp/orq-cli-measure-before-1`, `-before-2`, `-after-1` and `-after-2` are left for a
person to remove (`rm -rf`): the session that made this change may not run `rm` or `cargo clean`.

### One test binary for orq-features (2026-12-19)

orq-features' files under `tests/` are now modules of one test binary,
`crates/orq-features/tests/features/main.rs` (`--test features`): 85 of the 87 files. nextest names its tests
`orq-features::features <file>::<test>`, so a row of sections 2 and 3 that names `orq-features::<file>` is now
`orq-features::features <file>::…`. Two files stay their own binaries, each named with its reason in main.rs:
`ledger_location` calls `std::env::set_var("TDD_FEATURES_PATH", ...)` in its own process (the other ledger tests
resolve their ledger path in the same process), and `settings_bare_relative_path` calls `std::env::set_current_dir`,
which moves every relative path of the tests beside it. None installs a `#[global_allocator]`. The one test that reruns
itself in a child of the binary through `in_own_process_with_env`
(`archive::archiving_waits_for_the_ledger_lock_and_writes_nothing_when_it_stays_held`) names itself by module path now,
and the run command in `mvp11_end_to_end_demo`'s doc comment and in `docs/mvp-1.1-release-notes.md` is `--test features
mvp11_end_to_end_demo`, as is the path of `mcp_compat_fixtures.rs` in those notes. `crates/orq-test-support/tests/
one_test_binary_per_crate.rs` covers orq-features with those two files on its list.

Test counts, `run_tests` on `-p orq-features` (unit and integration tests, as `cargo test` runs them): 353 passed,
0 failed before and 353 passed, 0 failed after. (Inside a refactor feature `run_tests` reported 706 both times, exactly
twice 353, as for orq-cli above.) No test was changed, removed or skipped beyond the names and paths above.
(`cargo nextest list` is blocked in the sessions that made this change, so the counts are `cargo test`'s.)

Measured as for orq-core: `cargo build -p orq-features --tests --config build.incremental=false` into a new, empty
`--target-dir`, twice before the change and twice after, on the 4-CPU VM, without sccache statistics (the dependencies
came from sccache in all four, since the machine had built them before).

| build | orq-features test binaries | time | `target/` | load (1 min) |
|---|---:|---:|---:|---|
| before, first | 88 (87 files + the unit tests of the library) | 17.1 s | 1.4 GB | not read |
| before, second | 88 | 16.6 s | 1.4 GB | 6.0 when it ended |
| after, first | 4 (`features`, 2 separate files, unit tests) | 7.0 s | 275 MB | 4.4 when it ended |
| after, second | 4 | 7.3 s | 275 MB | 3.8 when it ended |

That is about 10 s (60%) of build time and 1.1 GB of `target/` less for this crate, some 13 MB and 120 ms per binary
removed. The after builds ran under less load than the before builds. Both builds were mostly cached dependencies, so
the share saved is smaller than for a cold build.

The measurement target dirs `/tmp/orq-features-measure-before-1`, `-before-2`, `-after-1` and `-after-2` are left for a
person to remove (`rm -rf`): the session that made this change may not run `rm` or `cargo clean`.

### One test binary for orq-agents, orq-git, orq-herdr and orq-test-support (2026-12-19)

The last four crates with files under `tests/` are done, so every crate with integration tests is one test binary now:
`crates/orq-agents/tests/agents/main.rs` (all 23 files), `crates/orq-herdr/tests/herdr/main.rs` (all 5),
`crates/orq-git/tests/git/main.rs` (11 of 17) and `crates/orq-test-support/tests/test_support/main.rs` (16 of 19), each
run with `--test <name>`. nextest names their tests `orq-agents::agents <file>::<test>`, `orq-git::git …`,
`orq-herdr::herdr …` and `orq-test-support::test_support …`. The same change moved the 13 orq-remote files added by the
Ask Orq group (the twelve `ask_orq_*.rs` files and `review_stale_change.rs`, 143 tests) into
`crates/orq-remote/tests/api/main.rs` as modules; two of them took `use crate::web_deps;` for the `mod web_deps;`
they had, and one `#[path]` to orq-core's `passkey_support` gained a `../`.

Nine files stay their own binaries, each named with its reason in main.rs:
- orq-git: `fetch_times_out` (sets and removes `GIT_SSH_COMMAND`, `GIT_SSH`, `GIT_CONFIG_GLOBAL`,
  `GIT_CONFIG_NOSYSTEM`, `PATH` and the fetch timeout variable), `pull_target` (puts a fake `git` first on `PATH`),
  `resolve_git_unavailable` (sets `PATH` to hide git), `resolve_inherited_env` (sets `GIT_DIR`, `GIT_WORK_TREE` and
  `GIT_COMMON_DIR`), `resolve_not_a_repo` (sets `GIT_CEILING_DIRECTORIES`) and `run_worktree` (calls `set_current_dir`,
  which moves every relative path of the tests beside it). The feature's spec expected five; reading the files found
  six.
- orq-test-support: `fake_agent_paths` and `private_temp_dirs` (both set `TMPDIR`) and `fixture_isolation` (sets
  `GIT_CONFIG_GLOBAL`).
- orq-agents and orq-herdr: none; no file sets a variable, changes the directory or installs an allocator.

Tests that name themselves changed with the move: the `--exact` child names in `process_temp_dir` and `own_process_env`
and the `in_own_process_with_env` name in `sandboxed_orq` are module paths now, `sandboxed_orq` and `nextest_retries`
run `--test test_support` with a `-E 'test(=<module>::<test>)'` filter, and `claude_md_rules` expects CLAUDE.md to name
`crates/orq-test-support/tests/test_support/no_shared_temp_dirs.rs` (it does). The selectors text in
`crates/orq-agents/src/lib.rs` now shows `--test agents changed_crates_prompt::` and tells a session to name a module of
a merged binary with a filter after `--test <name>`; `changed_crates_prompt` checks that text. The
`one_test_binary_per_crate` guard (now at `crates/orq-test-support/tests/test_support/one_test_binary_per_crate.rs`)
covers all nine crates; its only exceptions are the four `ORQ_TEST_FREE_DISK_BYTES` files of orq-remote, the six of
orq-git, the three of orq-test-support, the two of orq-features, the eleven of orq-orchestrator and orq-core's
`redact_memory`. Every guard still scans every crate's `src` and `tests`, subfolders included.

Test counts, `run_tests` on `-p orq-agents -p orq-git -p orq-herdr -p orq-test-support -p orq-remote` (unit,
integration and doc tests, as `cargo test` runs them): 2,485 passed, 0 failed before and 2,482 passed, 0 failed after.
The difference of 3 is not a lost test: the baseline run inside the refactor feature ran the feature's own target (the
guard `one_test_binary_per_crate`, 3 tests) a second time on top of the sweep, as for orq-cli above. The `#[test]`
functions per moved file are identical before and after: orq-agents 120, orq-git 68, orq-herdr 18, orq-test-support 78
and orq-remote's 13 files 143. No test was changed, removed or skipped beyond the names and paths above.
(`cargo nextest list` is blocked in the session that made this change, so the counts are `cargo test`'s.)

Measured as for orq-core: `cargo build -p orq-agents -p orq-git -p orq-herdr -p orq-test-support -p orq-remote --tests
--config build.incremental=false` into a new, empty `--target-dir`, twice before the change and twice after, on the
4-CPU VM, without sccache statistics (the dependencies came from sccache in all four, since the machine had built them
before). The five crates' build includes orq-core, orq-features and orq-orchestrator as dependencies, which have one
test binary each already, so only these crates' own test binaries differ:

| build | their integration-test binaries | time | `target/` | load (1 min) |
|---|---:|---:|---:|---|
| before, first | 77 (23 + 17 + 5 + 19 files, 13 orq-remote files) | 66 s | 1.9 GB | 3.7 when it ended |
| before, second | 77 | 51 s | 1.9 GB | 4.9 when it ended |
| after, first | 13 (`agents`, `herdr`, `git` and 6 files, `test_support` and 3 files) | 33.8 s | 912 MB | about 2.4 when it started |
| after, second | 13 | 34.4 s | 912 MB | about 2.4 when it started |

That is about 17 to 32 s (a third to a half) of build time and 1 GB of `target/` less for these five crates, some 15 MB
per binary removed. The before builds ran under about the same load as the after builds or more, so the time saved is
not an artefact of the load, but with a load of 2 to 5 on 4 CPUs the times are not exact.

The measurement target dirs `/tmp/orq-small-measure-before-1`, `-before-2`, `-after-1` and `-after-2`, and the
workspace ones below (`-ws-1`, `-ws-2`), are left for a person to remove (`rm -rf`): the session that made this change
may not run `rm` or `cargo clean`.

**The whole group.** With orq-core, orq-orchestrator, orq-cli, orq-features, orq-remote and these four crates done,
`cargo build --workspace --tests --config build.incremental=false` into a new, empty `--target-dir` takes 73 s the
first time and 63 s the second (cached), with a `target/` of 1.5 GB (load about 5.5 at the end), against section 5's
126 s, 81 s and 9.4 GB before the group. That is about 22% of the cached time and 84% of `target/` saved. (The workspace build was measured only after the group:
the before numbers are section 5's.)

## 6. The gate script (2026-12-19)

`scripts/gate.sh` runs the nextest command of the gate, `cargo nextest run --workspace --no-fail-fast --no-tests=pass`,
and leaves out the orq-remote web page tests (the `orq-remote::web` binary, 1,390 tests, about a quarter of the run's CPU
time) when nothing the run changed can affect them. Only about 40% of changes touch `crates/orq-remote`.

- It works out the changed files as everything that differs from the merge base with the base branch (`$ORQ_BASE_BRANCH`
  if set, else `main`), plus uncommitted and untracked files.
- A change under `crates/orq-remote/` or a crate it uses (`crates/orq-core/`, `crates/orq-orchestrator/`,
  `crates/orq-git/`, `crates/orq-agents/`, `crates/orq-features/`, `crates/orq-test-support/`), or to `Cargo.toml`,
  `Cargo.lock` or `.config/nextest.toml`, runs everything, exactly as the gate does without the script.
- Any other change adds `-E 'not binary_id(orq-remote::web)'` and first prints
  `gate: skipping orq-remote web page tests (no change in orq-remote or the crates it uses)`.
- If the changed files cannot be worked out (no merge base, no base branch, a git error) it runs everything and prints
  why. Extra arguments go on to `cargo nextest`, and the exit code is cargo nextest's.

The gate is switched to the script in the VM-local `.orq/run.toml` with `gate = ["bash", "scripts/gate.sh"]`. That file
is not committed and must not be. The doc tests (`cargo test --workspace --doc`) are not part of the script.

## 7. Scratch space on tmpfs (2026-12-19)

Disk syncs were the suite's largest cost: every scratch repo, run store, sqlite database and event log went to `/tmp`
on ext4 and was fsynced. The investigation `test-suite-keep-merge-or-cheapen` measured the six main test binaries with
only `TMPDIR=/dev/shm` changed (every test kept):

| | before | after |
|---|---:|---:|
| test-seconds, six main binaries | 1,952 | 852 |
| wall time | 540 s | 231 s |
| orq-core | 32 s | 1.7 s |
| orchestrator | 79 s | 34 s |
| api | 77 s | 24.6 s |
| cli | 211 s | 57.5 s |

One `orq run` in a cli test drops from about 1.1 s to 0.3 s. These are the investigation's numbers.

**The gate, before and after.** These numbers come from the gate itself: nextest's `Summary` line in each run's `gate.log`
(`~/.local/state/orq/logs/<run>/gate.log`), for the full orq-cli gate on this VM, one gate at a time. Every test passed
in every run. `scripts/test-speed.sh gate` was not run separately.

| run | date | tests | nextest time |
|---|---|---:|---:|
| run-1797661478-2861188-1 | 2026-12-19 17:46 | 5,338 | 463.6 s |
| run-1797666116-4054711-1 | 2026-12-19 18:53 | 5,316 | 466.7 s |
| run-1797666884-88687-1 | 2026-12-19 19:05 | 5,319 | 466.5 s |
| run-1797668809-416505-1 | 2026-12-19 19:35 | 5,327 | 472.0 s |
| run-1797669484-618640-1 | 2026-12-19 19:58 | 5,329 | 458.3 s |
| run-1797672043-1056042-1 | 2026-12-19 20:37 | 5,331 | 470.7 s |
| **before: median** | | | **466.6 s** |
| run-1797673097-1366282-1 (this change) | 2026-12-19 20:46 | 5,339 | 249.9 s |
| run-1797673811-1582756-1 | 2026-12-19 21:00 | 5,342 | 233.2 s |
| run-1797674499-1792460-1 | 2026-12-19 21:32 | 5,360 | 237.8 s |
| run-1797677231-2125965-1 | 2026-12-19 21:57 | 5,370 | 236.7 s |
| **after: median** | | | **237.2 s** |

The test step of the gate takes about 229 s less (49%), close to the investigation's 540 s to 231 s for the six main
binaries. The build and the other gate steps are unchanged. Gates that run only some packages (quick fixes, e.g. the 633
orq-core tests in 24 s) are not in the table. After these runs `/dev/shm` held 13 MB.

- The nextest `orq-sandbox` setup script (`.config/nextest.toml`) makes a private directory `/dev/shm/orq-test-XXXXXXXX`
  and writes `TMPDIR=<it>` to `$NEXTEST_ENV`. It runs before `orq-web-harness`, which reads `${TMPDIR:-/tmp}`, so the web
  harness directory moves to `/dev/shm` as well and still works without it.
- **RAM cost.** `/dev/shm` is RAM: 3.9 GB on this VM (half of 8 GB), shared by every parallel gate. The script only uses
  it when it is a writable tmpfs with at least 1 GiB free. Tests clean up their own `process_temp_dir` at exit; the
  per-run directory is removed by a later run once its nextest process (`owner.pid`) has gone, or after a day.
- **Fallback.** If `/dev/shm` is missing, not tmpfs, not writable, short of space (cleanup of old directories runs
  first) or mounted `noexec` (the script runs a small probe from the new directory), no TMPDIR line is written and tests
  use `/tmp` as before. Plain `cargo test` sets nothing and is unchanged.
- The guard test is `crates/orq-test-support/tests/test_support/nextest_scratch_on_tmpfs.rs`: it runs the script with a
  fake `$NEXTEST_ENV` and a fake shm path (`ORQ_TEST_SHM`).
