# Appendix A traceability: test or evidence per defect

G4 deliverable. The plan's Appendix A (`docs/silvestris-0.2.1/06-final-repair.md`)
maps each audit defect to its fixing task; this record fills the
"Test or evidence" column. Linux/Windows platform columns are filled by
J6/K3 per the plan; rows whose fixing task is in a future phase say so
instead of inventing a test.

Labels follow `AGENTS.md`: **verified compiled** = built and tests run on
this host (rustc 1.100.0, no rustup — see `docs/cleanup/testing.md`);
**verified emulator** = mock-worker/live-host tests; **source inspected**
= read, not run.

| # | Task(s) | Test or evidence |
|---|---|---|
| 1 | A1, A6, K1 | Baseline record `docs/cleanup/baseline/README.md` (**source inspected** run there; this host used rustc 1.100.0 without rustup, so the 1.98.1 pin is not met here). `cargo xtask win-check` is the standing compile check. Full Windows acceptance: pending K1. |
| 2 | C1, C2, C3 | Deletion. `docs/cleanup/dead-code.md`; C2 commit body carries the behaviour coverage map (old `tiling.rs` tests → `workspace_bridge` drop cases + console drag tests). |
| 3 | B2 | `docs/silvestris-0.2.1/evidence/errata.md` (created, **source inspected**). |
| 4 | F1 | `stale_revision_publish_never_moves_the_window_backwards` (window level, detached controller); `acknowledgement_barriers_do_not_move_backwards` (bridge). The two generation tests were deleted with the concept. |
| 5 | D3 | `every_bound_chord_is_unique_per_context`, `window_context_chords_have_modifiers`, `each_chord_dispatches_exactly_once`, `a_disabled_command_consumes_its_chord`, `no_chord_is_a_default_guest_key` (`keymap.rs` tests). |
| 6 | D2 | `space_with_console_focused_toggles_focused_not_selected` (`keymap.rs` tests). |
| 7 | D6 | `generated_keymap_doc_matches` (`keymap.rs` tests) against generated `docs/keymap.md`; `KEYS` deleted. |
| 8 | D6 | `shared_host_quit_chord_quits_only_in_shared_mode`; Settings Escape is the `settings.close` command (D6 commit; `docs/keymap.md` changed-shortcuts table). |
| 9 | D5 | `a_confirmation_keeps_its_target_when_selection_moves_and_drops_a_replaced_epoch` (`shared_commands/tests.rs`); confirmations present via Silvestris sheets (`lotus_window/modal.rs`, **source inspected**). |
| 10 | E4 | `transient_accept_failure_is_tolerated` (`shared_host/serve.rs` tests). |
| 11 | E4 | `authorize_peer_accepts_only_our_uid` (`shared_host/serve.rs` tests). |
| 12 | E4 | `stdin_eof_still_delivers_the_reply` (`shared_host/bridge.rs` tests). |
| 13 | E2 | `sequence_order_failures_and_idempotence` (`shutdown.rs` tests); root-handoff case in `tests/test_host_ownership.py`. |
| 14 | E3 | `hello_and_intents_round_trip` (`shared_host/handshake.rs` tests); `matching_bridge_reaches_the_server` (`serve.rs` tests). |
| 15 | E3 | `activation_counter_published_in_update_is_consumed_by_poll` (`lotus_window.rs` tests). |
| 16 | E5 | `approve_returns_before_stalled_scan_and_resolves_immediately`; `revoke_during_stalled_scan_refuses_immediately` (`supervisor.rs` tests). |
| 17 | E5 | Settings/trace selection via shared `OpenPanel` (`settings_window/assets.rs`, `lotus_window` trace path; **source inspected**); panel acceptance tests in `lotus_window/file_panel_acceptance.rs`. |
| 18 | E2 | `real_controller_shutdown_releases_root_after_clearing_state` (`shutdown.rs` tests); `Supervisor::release_root` used by `settings_layers` restart scenario. |
| 19 | E2 | Shutdown sequence tests above; `LotusApp` delegate wiring (**source inspected**, `lotus_app.rs`). |
| 20 | E1 | `every_mode_pair_conflicts_in_both_orders`, `every_flag_parses`, `missing_values_are_reported_per_flag`, `invalid_values_are_reported` (`launch_args.rs` tests); no `set_var` (xtask S12). |
| 21 | E4 | `PipeInstance` enum + checked `runtime_directory` error (**source inspected**, `local_socket.rs`/`local_mcp.rs`); transport tests in rows 10–12. |
| 22 | F2 | `second_focused_snapshot_focuses_the_second_group`, `apply_focus_reports_refusal_for_an_unknown_group`, `rejection_restores_the_focused_acknowledged_projection` (`workspace_bridge.rs` tests). |
| 23 | F3 | `touch_moved_between_consoles_releases_the_old_target` (`keymap.rs` tests); `retargeting_a_touch_drops_the_old_coordinates_until_set` (`lotus_window/input.rs` tests). |
| 24 | F4 | `newest_inspection_selection_wins_after_stall` + stalled-inspector scenarios (`responsive_controller.rs` tests). |
| 25 | G1 | `sidebar_artwork_child_follows_the_resolved_slot` (wrapper bounds == slot at 100%/150%, 22px hit target unchanged). |
| 26 | G1, G2 | `set_focused_screens_sends_set_screen_layout_through_detached_controller`; `detached_publish_wakes_poll_and_drains_commands`. |
| 27 | G3 | Scenario tests per G3 commit bodies: tiled ×11, breakpoints ×14, settings parity ×5, shell ×10, toolbar ×4, palette ×4 + guest-tools helpers, navigation ×9, bindings ×5, controls ×4, view-menu ×5, record ×4, presets ×6, layers ×9, routing ×12 + soak journey, responsive ×12, native-controller ×7, MCP parity ×5, recording ×3, gdb-azahar ×5, timeline ×4, snapshots ×6, kernel ×6, shared-debugger ×10, saved-defaults ×3, source-identity ×5, devkitPro ×5, variables ×7, cpu-steps ×7, peripheral ×14, session-controls ×9, source-steps ×12, gpu-saved phase helpers. Test-tier S03 baseline is empty. |
| 28 | H0–H5 | `cargo xtask structure --report`: `LotusWindow` is 16 fields, 23 methods, one impl file, 795 production lines; S17 has no `LotusWindow` finding. The window is decomposed into `shell_frame`, `shell_view`, `poll_reducer`, `root_actions`, `pane_targets` and `window_setup`. `cargo test -p lotus-desktop --lib`: 353 passed. |
| 29 | H6 | `Loops` is gone: `BackgroundLoops` (S04: 4 fields) hands each loop its own struct, and `cargo xtask structure --rule S03` is empty, so every loop `run` is under 60 lines. |
| 30 | H7 | `Supervisor` is 13 fields and 40 methods (S04 report) behind the facade; S02 is empty. Debug routes take their narrow owners, and `inactive_session_refuses_before_the_feature_check` pins the precondition order. MCP parity tests stay green in the G3 suite. |
| 31 | H8 | `SettingsWindow` is 16 fields and owns its panes; S17 has no `SettingsWindow` finding. The one S05 exception (1194 lines) carries its reason in `xtask/exceptions.toml`. Settings parity tests are in the G3 suite. |
| 32 | H9 | `variables/` is seven leaves (`dwarf`, `expression`, `location`, `materialize`, `node`, `scope_scan`, `variable_inspector`); `pub(crate)` is down to two items in `dwarf.rs`, and `impl Symbols` exists only in `symbols.rs`. `cargo test -p lotus-debugger` verifies the split. |
| 33 | H5–H10 | S02 empty (`cargo xtask structure --rule S02` prints nothing): every non-leaf module is mod lines and re-exports over its leaves. |
| 34 | H1–H11 | S03 empty (`cargo xtask structure --rule S03` prints nothing) and no S03 entries remain in `xtask/exceptions.toml`. |
| 35 | H1, H10 | `shared_commands/scope.rs` is deleted (`da2404a`): `SessionCommand` id resolution moved to `descriptors.rs` beside the type, the remainder was renamed `intents.rs` after what it holds, and the inspector helpers live with `InspectorPane` (H1 `19bdac3`). |
| 36 | I1 | S12 empty (`cargo xtask structure --rule S12`); the poison helper panics with the owner and field name (`crates/session/src/poison.rs`), and `crates/session/src/supervisor.rs` poisons a mutex on a spawned thread and asserts the panic message. |
| 37 | I2 | S06/S07/S08 empty; no `DebugCommand as D`. The advisory reports are `--report qualified-types` and `--report imported-functions`; counts and the kept exceptions are in `docs/cleanup/imports.md`. |
| 38 | I3 | S11 empty, including the `.ok()` half (only weak-handle `update`/`read_with` discards are accepted); the replacement table and every repaired site are in `docs/cleanup/let-underscore.md`. |
| 39 | I4 | clippy `unwrap_used` production baseline empty; the byte slices use `first_chunk::<8>()` with invariant `expect` messages. |
| 40 | I5 | `docs/cleanup/shared-state.md`: one row per Rc/Arc/RefCell/Cell/Mutex field (from `cargo xtask structure --report --report shared-state`), each with sharer, threads and reason; framework-forced shares have `exceptions.toml` entries. |
| 41 | I6 | S19 empty; named structs replace the flagged tuples and `AssignMode` replaces the assign bool; decisions in `docs/cleanup/bool-params.md`. |
| 42 | I7 | Every unsafe block has `// SAFETY:` (including the Windows file-version block `win-check` alone can see); OS FFI sits in `platform/` leaves; `#![warn(missing_docs)]` is on every library crate; the `#[must_use]` types and the `#[non_exhaustive]` decision are recorded (`docs/cleanup/non-exhaustive.md`). |
| 43 | C4, C5 | Deletion/cleanup commits C4/C5; S10/S11/S15/S16 entries for the touched files removed from the ratchet baseline (verify in `xtask/baseline.toml` history). |
| 44 | B1 | Deletion of the root transcript; H01/H02 clean under `cargo xtask check`. |
| 45 | B3 | One-line encoding fix in `supervisor.rs`; H04 clean under `cargo xtask check`. |
| 46 | A3, A8 | Workspace lint policy `[workspace.lints]` + `clippy.toml`/`rustfmt.toml`; `.github/workflows/linux.yml` runs `cargo xtask ci` on branch pushes. |
| 47 | J4 | Pending Phase J (four-theme toolbar + live keyboard evidence on X11/Wayland). |
| 48 | J3 | Pending Phase J (Settings 75%, 75/200 overlap, unsupported-message text). |
| 49 | J2 | Pending Phase J (windowed MCP pixel test, backpressure, 2×–4× capture, parity scenarios). |
| 50 | J1 | Pending Phase J (`tools/build-debug-fixture.py` objcopy fix + its unit test). |
| 51 | J5 | Pending Phase J (Ubuntu 24.04 glibc-baseline AppImage). |
| 52 | J4 | Pending Phase J (headless Wayland activation record). |
| 53 | K2, K3 | Pending Phase K (Windows shared host, package, desktop.json replacement). |
| 54 | D1, D3 | `docs/keymap-spec.md` R5; descriptors use `silvestris::standard_menus::ids` constants (**source inspected**, `shared_commands/descriptors.rs`); keymap conformance tests in row 5. |

Platform columns (Linux/Windows per row) are filled by J6 and K3 as the
plan prescribes; completed rows above are **verified emulator** (mock
workers/hosts) or **verified compiled** on Linux, never hardware.
