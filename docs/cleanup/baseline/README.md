# Baseline at `46f7244`

This directory is the comparison point for `docs/silvestris-0.2.1/06-final-repair.md`.
Every log was produced from a clean `target/` (`cargo clean` first) on the
`cleanup/silvestris-0.2.1` branch at `46f7244`, with `RUSTUP_TOOLCHAIN` unset.

## Environment

| Item | Value |
|---|---|
| Toolchain | `rustc 1.98.1 (48a229cea 2026-09-01)`, LLVM 22.1.8, via rustup and `rust-toolchain.toml` |
| Host triple | `x86_64-unknown-linux-gnu` |
| Host OS | Linux 7.3.6-300.fc45.x86_64 (Fedora 45) |
| Silvestris | `cb3fd8a558d7fddc5791085959fd9d2a96ab65a0` (v0.2.1) |
| GPUI | `6b720973027999bae402df23d469026f4cced988` |
| Windows target | `x86_64-pc-windows-gnu`, MinGW GCC 16.2.1 and windres 2.46.0 |

The host grants no root, so the Fedora `mingw64-*` packages could not be
installed with `dnf`. Their RPMs were unpacked under
`~/.local/mingw64/usr`; every Windows cross-check in this directory ran with
`~/.local/mingw64/usr/bin` first on `PATH`. `cargo xtask win-check` reports
the missing `x86_64-w64-mingw32-windres` as an environment error when that
directory is not on `PATH`.

## Results

| Log | Command | Exit | Duration |
|---|---|---|---|
| `01-mock-native-build.log` | `cargo build --locked -p lotus-session --bin lotus-mock-native` | 0 | 12s |
| `02-test-all-targets.log` | `cargo test --locked --workspace --all-targets` | 0 | 75s |
| `03-test-doc.log` | `cargo test --locked --workspace --doc` | 0 | 3s |
| `04-clippy.log` | `cargo clippy --locked --workspace --all-targets -- -D warnings` | 0 | 29s |
| `05-fmt-check.log` | `cargo fmt --all -- --check` | 0 | 1s |
| `06-win-check-wgi.log` | `cargo check --locked -p lotus-desktop --target x86_64-pc-windows-gnu --lib --bins --features wgi` | 0 | 45s |
| `07-win-check-xinput.log` | `cargo check --locked -p lotus-desktop --target x86_64-pc-windows-gnu --lib --bins --no-default-features --features xinput` | 0 | 38s |

Test totals: **498 passed, 0 failed, 26 ignored** across all targets;
0 doc tests.

No test fails. Both Windows feature sets compile, so task C1 has no Windows
cross-check error to fix.

## Ignored tests

Each is ignored for a missing external input, not for a known failure.

| Test | Reason recorded by the test |
|---|---|
| `cli_binds_only_the_loaded_build` | requires `LOTUS_NATIVE_WORKER`, `LOTUS_DEBUG_FIXTURE` and `LOTUS_DEBUG_FIXTURE_GCC` with adjacent ELFs |
| `cli_inspects_variables` | requires `LOTUS_NATIVE_WORKER` and `LOTUS_VARIABLES_FIXTURE` with its adjacent ELF |
| `cli_sets_source_breakpoints_and_steps_lines` | requires `LOTUS_NATIVE_WORKER` and `LOTUS_SOURCE_FIXTURE` with its adjacent ELF |
| `lotus_window::breakpoints::tests::mounted_breakpoint_manager_controls_citnlo` | requires `LOTUS_NATIVE_WORKER` and `LOTUS_FIXTURE` |
| `real_discord_accepts_every_state` | changes the real Discord status of the signed-in user |
| `controller_runs_primary_and_secondary_sessions_shared_with_mcp` | requires external native worker and homebrew fixture |
| `cpu_steps_and_symbols_use_the_owned_arm_thumb_fixture` | requires `LOTUS_NATIVE_WORKER` and `LOTUS_DEBUG_FIXTURE` with the adjacent owned ELF |
| `gdb_reports_unsupported_on_azahar` | requires `LOTUS_AZAHAR_WORKER` and `LOTUS_FIXTURE` |
| `inspectors_use_shared_debugger_and_parse_large_traces_in_background` | requires `LOTUS_NATIVE_WORKER` and `LOTUS_FIXTURE` |
| `kernel_explorer_observes_thread_identity_and_native_deadlock` | requires `LOTUS_NATIVE_WORKER` and `LOTUS_DEBUG_FIXTURE` |
| `peripheral_and_system_operations_match_mcp` | requires `LOTUS_NATIVE_WORKER` and `LOTUS_DEBUG_FIXTURE` with its owned ELF |
| `prepared_movie_survives_renderer_fallback` | requires `LOTUS_NATIVE_WORKER` and `LOTUS_DEBUG_FIXTURE` |
| `saved_debugger_defaults_reach_the_worker_from_both_clients` | requires `LOTUS_NATIVE_WORKER` and `LOTUS_DEBUG_FIXTURE` |
| `session_controls_and_reads_match_mcp` | requires `LOTUS_NATIVE_WORKER` and `LOTUS_DEBUG_FIXTURE` |
| `snapshots_and_movies_use_the_owned_fixture` | requires `LOTUS_NATIVE_WORKER` and `LOTUS_DEBUG_FIXTURE` |
| `source_breakpoints_and_steps_follow_the_bound_build` | requires `LOTUS_NATIVE_WORKER`, `LOTUS_SOURCE_FIXTURE(_GCC, _SHIFTED)` and `LOTUS_DEBUG_FIXTURE` builds with adjacent ELFs |
| `source_identity_binds_only_the_loaded_build` | requires `LOTUS_NATIVE_WORKER` and `LOTUS_DEBUG_FIXTURE(_GCC, _SHIFTED)` builds with adjacent ELFs |
| `timeline_preserves_event_loss_and_citrace_provenance` | requires `LOTUS_NATIVE_WORKER` and `LOTUS_DEBUG_FIXTURE` |
| `variables_follow_dwarf_locations` | requires `LOTUS_NATIVE_WORKER` and `LOTUS_VARIABLES_FIXTURE(_GCC)` builds with adjacent ELFs |
| `mcp_matches_native_api_and_scopes_assets_sessions_resources` | requires external native worker and homebrew fixture |
| `a_recorded_session_replays_through_the_scenario_runner` | requires `LOTUS_NATIVE_WORKER` and `LOTUS_INPUT_FIXTURE` with an adjacent ELF |
| `four_native_workers_survive_forced_sibling_failure` | requires explicitly supplied native executable and homebrew fixture |
| `native_lifecycle_frames_input_and_safe_reads` | requires explicitly supplied native executable and homebrew fixture |
| `shared_previews_match_capture_per_worker_and_epoch` | requires explicitly supplied native executable and homebrew fixture |
| `supervisor_bounds_concurrent_sessions_and_retains_scoped_artifacts` | requires explicitly supplied native executable and homebrew fixture |
| `supervisor_traffic_stays_inside_the_worker_request_window` | requires explicitly supplied native executable and homebrew fixture |
