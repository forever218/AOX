# V2 End-to-End Acceptance Matrix

Date: 2026-12-01. Status: executed on Windows for V2-47. The full workspace
suite, including every test named below, passed with
`CARGO_BUILD_JOBS=2 cargo test --workspace -- --test-threads=2` (exit 0). The
Unix lane is tracked separately in [cross-platform.md](cross-platform.md).

V2-47 asks for scripted Windows scenarios covering the V2 product surface and
for the same flows through SDK and ACP where those surfaces exist. This
document is the matrix: every scenario names the test that proves it, and
anything that needs a live provider or an external extension is listed as out
of scope instead of being counted as a passing test.

The new end-to-end tests live in:

- `crates/aox-api/tests/acceptance_v2.rs`
- `crates/aox-sdk/tests/acceptance_v2.rs`
- `crates/aox-acp/tests/acceptance_v2.rs`

Existing tests are referenced rather than duplicated when they already cover a
scenario.

## Matrix

| # | Scenario | API and core | TUI (aox-tui) | SDK (aox-sdk) | ACP (aox-acp) |
|---|---|---|---|---|---|
| 1 | Fresh session in Auto | A1, A5, P1 | T1 | S1, S4 | C1 |
| 2 | Workspace edit without a prompt | A1, A5 | T15 | S1 | C1 |
| 3 | Protected path ask/deny | A2, P2, P3 | T16 | S6 | C5 |
| 4 | `/cd` to a second project and back | A3, A6 | T2, T3, T4 | S2 | C2, C7, C8 |
| 5 | Resume replays cwd | A3, A6, A7 | T2 | S2, S5 | C2, C9 |
| 6 | Plan review | A19-A24 | T5, T6, T7 | S7 | C3, C4 |
| 7 | Goal continuation | A16, A17, A18 | T8 | Not exposed (goal CRUD only) | Not exposed |
| 8 | Background job | A14, A15 | T9 | Not exposed | Not exposed |
| 9 | Subagent | A11, A24, A25 | T10 | Shared core runtime | A24 (ACP child provider) |
| 10 | Team task | A4, A12, M2, M3 | T11 | Not exposed | Not exposed |
| 11 | Mock MCP OAuth | M1, A13 | T12 | Not exposed | C6 |
| 12 | Crash and recover | A8, R1-R5 | T13 | S3, S5 | C9 |
| 13 | Diagnostics export | A9, A10 | T14 | Not exposed | Not exposed |

The API and core column includes the policy, session-store, MCP, and team tests
that back the API behavior.

### Test index

API acceptance tests (new):

- A1 `crates/aox-api/tests/acceptance_v2.rs::a_fresh_auto_session_writes_without_a_prompt`
- A2 `crates/aox-api/tests/acceptance_v2.rs::protected_paths_deny_writes_and_ask_before_reads`
- A3 `crates/aox-api/tests/acceptance_v2.rs::cd_to_a_second_project_and_back_replays_on_resume`
- A4 `crates/aox-api/tests/acceptance_v2.rs::a_team_task_round_trips_through_the_model_tool`

API existing tests:

- A5 `crates/aox-api/tests/core.rs::auto_mode_records_the_classifier_decision`
- A6 `crates/aox-api/tests/core.rs::working_directory_changes_and_survives_reopen`
- A7 `crates/aox-api/tests/core.rs::a_resumed_session_applies_the_recorded_directory_to_policy`
- A8 `crates/aox-api/tests/core.rs::a_resumed_interrupted_turn_continues_on_request`
- A9 `crates/aox-api/tests/core.rs::diagnostics_export_redacts_credentials`
- A10 `crates/aox-api/tests/core.rs::diagnostics_metrics_replay_recorded_cost_cache_and_histogram`
- A11 `crates/aox-api/tests/core.rs::background_task_notification_starts_a_parent_turn`
- A12 `crates/aox-api/tests/core.rs::the_team_tool_is_registered_when_a_board_exists`
- A13 `crates/aox-api/tests/core.rs::configured_mcp_servers_require_digest_approval`
- A14 `crates/aox-api/tests/jobs.rs::a_background_shell_job_notifies_the_idle_agent`
- A15 `crates/aox-api/tests/jobs.rs::shutdown_kills_a_running_background_job`
- A16 `crates/aox-api/tests/goals.rs::the_idle_driver_runs_a_round_and_blocks_at_the_cap`
- A17 `crates/aox-api/tests/goals.rs::a_resumed_goal_is_active_but_disarmed_until_resumed`
- A18 `crates/aox-api/tests/goals.rs::a_goal_blocked_by_the_model_asks_the_user_first`
- A19 `crates/aox-api/tests/plans.rs::an_approved_plan_leaves_plan_mode`
- A20 `crates/aox-api/tests/plans.rs::keeping_planning_keeps_plan_mode_and_carries_feedback`
- A21 `crates/aox-api/tests/plans.rs::cancelling_plan_review_ends_the_turn_and_keeps_plan_mode`
- A22 `crates/aox-api/tests/plans.rs::a_resumed_plan_review_restores_the_durable_pre_plan_mode`
- A23 `crates/aox-api/tests/plans_mid_turn.rs::entering_plan_mid_turn_refreshes_the_next_request`
- A24 `crates/aox-api/tests/acp_provider.rs::acp_children_run_in_their_cwd_and_resume`
- A25 `crates/aox-api/tests/acp_provider.rs::the_task_tool_reaches_the_acp_provider_through_the_registry`

Policy tests:

- P1 `crates/aox-policy/tests/policy.rs::auto_allows_unlisted_workspace_work_but_keeps_deny_ask_and_open_world`
- P2 `crates/aox-policy/tests/policy.rs::bypass_allows_ordinary_shell_but_not_protected_paths`
- P3 `crates/aox-policy/tests/policy.rs::path_policy_boundaries_and_protected_paths`

SDK acceptance tests (new):

- S1 `crates/aox-sdk/tests/acceptance_v2.rs::sdk_auto_session_writes_without_an_approval`
- S2 `crates/aox-sdk/tests/acceptance_v2.rs::sdk_cd_round_trip_and_resume_replay_the_working_directory`
- S3 `crates/aox-sdk/tests/acceptance_v2.rs::sdk_resume_continues_an_interrupted_turn`

SDK existing tests:

- S4 `crates/aox-sdk/tests/sdk.rs::sdk_runs_prompts_waits_and_reports_events`
- S5 `crates/aox-sdk/tests/sdk.rs::sdk_resumes_a_persisted_session`
- S6 `crates/aox-sdk/tests/sdk.rs::sdk_reverse_approval_allows_the_tool`
- S7 `crates/aox-sdk/tests/sdk.rs::sdk_lists_dispatches_and_reloads_native_commands`

ACP acceptance tests (new):

- C1 `crates/aox-acp/tests/acceptance_v2.rs::acp_auto_session_writes_without_a_permission_request`
- C2 `crates/aox-acp/tests/acceptance_v2.rs::acp_cd_round_trip_is_durable_and_resumes_at_the_origin`
- C3 `crates/aox-acp/tests/acceptance_v2.rs::acp_plan_review_round_trips_through_the_question_channel`

ACP existing tests:

- C4 `crates/aox-acp/tests/acp.rs::acp_set_mode_changes_the_next_tool_decision`
- C5 `crates/aox-acp/tests/acp.rs::acp_permission_round_trip_executes_the_tool`
- C6 `crates/aox-acp/tests/acp.rs::acp_mounts_a_client_http_mcp_server`
- C7 `crates/aox-acp/tests/acp.rs::acp_outside_working_directory_requires_trust`
- C8 `crates/aox-acp/tests/acp.rs::acp_grants_additional_directories_and_keeps_them_across_resume`
- C9 `crates/aox-acp/tests/acp.rs::acp_runs_a_prompt_and_lists_and_resumes_sessions`

TUI tests:

- T1 `crates/aox-tui/tests/smoke.rs::startup_maps_config_to_core_settings`
- T2 `crates/aox-tui/tests/smoke.rs::header_shows_provider_and_workspace`
- T3 `crates/aox-tui/src/app.rs` tests::`cd_and_add_dir_reach_the_session_service`
- T4 `crates/aox-tui/src/app.rs` tests::`directory_picker_browses_and_uses_the_current_directory`
- T5 `crates/aox-tui/tests/smoke.rs::plan_review_modal_renders_the_plan_and_scrolls`
- T6 `crates/aox-tui/tests/smoke.rs::plan_review_keeps_actions_visible_on_a_short_terminal`
- T7 `crates/aox-tui/tests/smoke.rs::a_long_plan_scrolls_to_its_end`
- T8 `crates/aox-tui/tests/smoke.rs::an_active_disarmed_goal_renders_and_hints_at_resume`
- T9 `crates/aox-tui/tests/smoke.rs::function_keys_open_overlays`
- T10 `crates/aox-tui/tests/smoke.rs::context_attachments_are_hidden_and_subagent_notices_are_labeled`
- T11 `crates/aox-tui/tests/smoke.rs::tasks_panel_renders_the_registry`
- T12 `crates/aox-tui/tests/smoke.rs::mcp_panel_shows_auth_state_and_url`
- T13 `crates/aox-tui/tests/smoke.rs::recovery_banner_reports_closed_work`
- T14 `crates/aox-tui/tests/smoke.rs::diagnostics_show_runtime_health_and_export_a_report`
- T15 `crates/aox-tui/src/screens.rs` tests::`presentation_cards_render_only_after_the_turn_ends`
- T16 `crates/aox-tui/tests/smoke.rs::approval_modal_renders_and_defaults_to_deny`

Recovery and MCP tests:

- R1 `crates/aox-session-jsonl/tests/store.rs::torn_tail_is_truncated_before_append`
- R2 `crates/aox-session-jsonl/tests/store.rs::open_turn_is_closed_by_recovery`
- R3 `crates/aox-session-jsonl/tests/store.rs::recovery_closes_orphan_approvals_and_reports`
- R4 `crates/aox-session-jsonl/tests/store.rs::recovery_reports_the_discarded_byte_count`
- R5 `crates/aox-session-jsonl/tests/store.rs::recovery_distinguishes_unstarted_calls_once_a_start_marker_exists`
- M1 `crates/aox-mcp/tests/oauth.rs::oauth_pkce_registration_authorizes_and_reconnects`
- M2 `crates/aox-team/src/lib.rs` tests::`claims_are_cas_guarded_and_owners_complete`
- M3 `crates/aox-api/src/team_gate.rs` tests::`a_teammate_request_reaches_the_lead_and_returns_the_decision`

The TUI rows assert the presentation and input surface (header, modal, cards,
roster keys) for flows whose enforcement lives in the core; they do not re-run
the full core flow through a terminal.

## Scenario notes

- Fresh Auto session: A1 reads `AoxConfig::default().permissions.mode` and
  applies that shipped default to a fresh session, while the kill-switch path
  stays in `crates/aox-api/tests/core.rs::the_auto_kill_switch_forces_manual_mode`.
  The ACP variant C1 asserts `modes.currentModeId == "auto"` on `session/new`.
- Workspace edit without a prompt: A1 and S1 assert both the file content and
  the absence of an approval event/request. A1 also checks the `PolicyDecided`
  audit record and the V2-27 `WorkspaceChanges` summary.
- Protected paths: A2 proves a write to `.git/config` is denied without an
  approval and leaves the file untouched, while a read asks and honors the
  rejection. The SDK/ACP rows point at their approval-bridge tests because the
  decision itself is owned by the shared policy engine.
- `/cd` and resume: A3 moves to a second project with durable trust, moves back,
  reopens, and asserts the replayed directory and the two durable
  `WorkingDirectoryChanged` events. S2 and C2 cover the same round trip through
  the SDK and ACP services. C2 also checks that a relative move after resume
  resolves under the resumed directory.
- Resume replays cwd: A7 is the non-origin proof that a recorded directory
  reaches the resumed policy; A3 proves the round-trip case.
- Plan review: A19-A22 cover approve, keep planning, cancel, and resume at the
  API. C3 adds the ACP exit-plan review over `session/request_user_question`.
  The TUI rows cover the scrollable Markdown modal. The SDK exposes the plan
  command and the user-question bridge but does not add a second
  scripted-provider fixture in this matrix.
- Goal continuation: A16 proves the idle round driver and its cap, A17 the
  disarmed-on-restart rule, and A18 the blocker question. Goals are a core
  session feature; ACP has no goal surface and the SDK only dispatches goal
  commands, so automatic continuation is not re-exercised through either.
- Background job: A14 is Windows-only in practice because it runs a PowerShell
  command through the shell tool; A15 uses `ping.exe` on Windows and `sleep`
  elsewhere. Jobs are not an RPC surface.
- Subagent: A11 covers the in-process async notification turn; A24/A25 cover
  the out-of-process ACP child provider. SDK sessions share the same core
  runtime; no separate SDK scenario is added.
- Team task: A4 drives `add` and `claim` through the model-facing `team` tool
  and reloads the durable `team.json`. M2/M3 cover the board CAS and the
  teammate approval relay.
- Mock MCP OAuth: M1 uses wiremock discovery/registration/token endpoints and
  the real loopback callback; it does not open a system browser. C6 covers a
  client HTTP MCP mount through ACP.
- Crash and recover: R1-R5 cover torn tails, open turns, orphan approvals, and
  started-not-finished calls in the JSONL store. A8 covers one continuation at
  the API; S3 does the same through SDK resume. ACP implements
  `continueInterrupted`, but the matrix reuses the normal ACP resume path (C9)
  rather than adding a second scripted-provider fixture.
- Diagnostics export: A9 and A10 cover redaction, cost, cache attribution, and
  the token histogram; T14 covers the TUI export action. SDK and ACP expose no
  diagnostics export method.

## Windows-only and platform notes

- V2-47 is a Windows acceptance row. The scripted matrix is expected to run on
  the Windows lane; the Unix lanes are V2-44.
- The background-job tests depend on PowerShell (`Write-Output`) and
  `ping.exe`, and process-tree termination uses the Job Object helper in
  `crates/aox-sandbox-win`. They are not a portability claim.
- M1 asserts that the stored OAuth grant does not contain the bearer token in
  raw bytes only under `cfg!(windows)`; on other platforms the at-rest
  protection is backend-defined.
- The protected-path tests rely on the path policy's Windows case-insensitive
  comparison. Policy-level UNC, case, and symlink coverage stays in
  `crates/aox-policy/tests/policy.rs`.
- TUI tests use `TestBackend`; no real terminal, clipboard (OSC 52), or OS
  font/theme behavior is asserted here.

## Out of scope

These require a live provider or an external extension and are not represented
as passing tests:

- A hosted live provider run, including an unreachable-endpoint retry. The
  opt-in harness is `crates/aox-api/tests/live.rs` (`AOX_LIVE_PROVIDER`,
  `AOX_LIVE_MODEL`, `AOX_LIVE_KEY_ENV`); evidence is recorded in
  [real-world-verification.md](real-world-verification.md).
- A real third-party stdio or HTTP MCP server from another author, and an
  external-author plugin install with grants, digest binding, disable, and
  uninstall. See [real-world-verification.md](real-world-verification.md).
- The browser MCP preset (Playwright or Chrome DevTools), which needs an
  external browser/extension; the mounted HTTP MCP path is covered by C6.
- A real OAuth authorization in a system browser; M1 deliberately uses the
  loopback callback with wiremock.
- The independent human security audit and the external audit kit.
- Real interactive TUI sessions beyond `TestBackend`; V2-35 snapshot and
  interaction tests cover those surfaces separately.

## Running the matrix

The matrix uses mock providers, wiremock, and loopback services; it needs no
API key. The job tests do run local PowerShell/ping processes. Run from the
repository root on Windows:

```powershell
cargo test -p aox-api --test acceptance_v2
cargo test -p aox-sdk --test acceptance_v2
cargo test -p aox-acp --test acceptance_v2
cargo test -p aox-api --test core --test jobs --test goals --test plans --test plans_mid_turn --test questions --test runtime --test acp_provider
cargo test -p aox-policy
cargo test -p aox-session-jsonl --test store
cargo test -p aox-mcp --test oauth
cargo test -p aox-tui --test smoke
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The Windows workspace run completed green on 2026-12-01. Per the task-list
rule, the row closes only when the tests and this document are committed
together; the commit also carries the peripheral gates (`fmt`, `clippy`,
rustdoc, and `cargo deny`). Re-run these commands before tagging a release.
