# Test tooling: acceptance, coverage and mutation testing

`cargo xtask` owns the test entry points. This record says what each one
runs, what counts as a pass, and what this host could not run.
Toolchain for every recorded run on this host: the system
`rustc 1.100.0`, host `x86_64-unknown-linux-gnu`; no rustup is
installed here, so the pinned 1.98.1 toolchain is **not** met on
this host (toolchain acceptance is a Phase J item). **Verified
compiled**: the commands below were built and exercised on that
host; **source inspected** marks harness arguments read from each
script.

## `cargo xtask accept linux [--native] [--display x11|wayland]`

Builds the debug binaries, starts a display server, runs every Linux
harness under `tests/` with the arguments that script declares, and
writes `target/xtask-accept/<timestamp>/` with one log per harness and a
`summary.json` (harness, command, exit code, duration, display,
compositor).

- `--display x11` (default) starts `Xvfb :99 -screen 0 1920x1080x24` and
  then a minimal window manager (`openbox`, else `xfwm4`) when one is
  installed; harnesses that wait for `_NET_ACTIVE_WINDOW` need it.
- `--display wayland` starts `weston --backend=headless` or headless
  `sway` and exports `WAYLAND_DISPLAY` and `XDG_RUNTIME_DIR`.
- A harness whose output contains a skip marker is recorded `skipped`,
  never a pass. A harness that needs a fixture variable
  (`LOTUS_TEST_CONFIG`, `LOTUS_FIXTURE`) and finds none is also
  `skipped`, with the reason in `summary.json`.
- `--native` adds `test_windowed_mcp.py`, `test_control_backpressure.py`
  and `test_mcp_native.py`, which need a real worker and fixture.

Harness arguments (**source inspected** from each script's
`argparse`/`sys.argv`): `test_build_config.py`,
`test_package_linux.py` and `test_apprun.py` take no arguments;
`test_headless_smoke.py` takes the binaries directory;
`test_shared_desktop_linux.py`, `test_shared_desktop_gestures.py`,
`test_installed_launch.py` and `test_host_ownership.py` take
`desktop worker output`; `test_packaged_appdir.py` takes
`desktop mcp worker output`; the three `--native` harnesses take the
configured paths in `accept.rs`. No harness was rewritten.

**Verified compiled / not run on this host:** `cargo xtask accept linux`
builds the binaries, then reports `accept linux: x11 is requested but
its compositor is not installed` and exits 1, because neither `Xvfb`
nor a window manager is installed here (`which Xvfb openbox weston sway
xfwm4` finds none). The same holds for `--display wayland`. That is an
environment failure, recorded as such; the harnesses were not run.
`cargo xtask setup` prints the install commands.

## `cargo xtask coverage [--record]`

Runs `cargo llvm-cov --locked --workspace --lcov`, parses per-crate line
coverage from `target/lcov.info`, and compares it with `[coverage]` in
`xtask/baseline.toml`. A drop over 0.5 percentage points fails; a crate
with no baseline fails until `--record` writes one. If `cargo-llvm-cov`
is missing, xtask prints the install command and exits 1.

**Not run on this host:** `cargo-llvm-cov` is not installed, so
`cargo xtask coverage` prints `install: cargo install cargo-llvm-cov`
and exits 1. `[coverage]` in the baseline is therefore still empty; the
weekly CI job (A8) records the first values.

## `cargo xtask mutants`

Runs `cargo mutants --in-place --no-shuffle -f <file>` for each file in
`[mutation_targets]` of `xtask/structure.toml` (the pure policy modules
in A7). Every missed mutant must be killed by a test or listed in
`xtask/mutants-allow.toml` with the reason it is equivalent; unexplained
survivors fail the command.

**Verified compiled** with cargo-mutants 27.1.0 (G4), run through
`cargo xtask mutants`, which drives unexplained survivors to zero.
`--in-place` is required: copying sources to a temp dir breaks the
detached-host tests, which locate `lotus-mock-native` under the
checkout's `target/debug`. The gate counts only `Missed` summaries;
a `Timeout` mutant hangs under test and counts as killed.

First-run counts per target file (tested / caught / unviable /
missed / timeout), and how each miss was closed:

| File | Counts | Closure |
|---|---|---|
| `session/src/root_lock.rs` | 12 / 5 / 3 / 3 / 1 | All 3 misses allowlisted (below). |
| `session/src/workspace.rs` | 81 / 68 / 5 / 8 / 0 | 6 killed by new tests (`screens_of` guards, `defaults()`, deleted Split-ratio arm); 2 allowlisted. |
| `session/src/host_resolve.rs` | 55 / 25 / 5 / 25 / 0 | 19 killed by new direct tests; 6 in `cfg(windows)` bodies allowlisted. |
| `session/src/asset_catalog.rs` | 48 / 35 / 10 / 2 / 1 | Both misses killed by new tests; the timeout (`unique` suffix `*=`) never terminates, killed by hang. |
| `desktop/src/workspace_bridge.rs` | 86 / 71 / 12 / 3 / 0 | All 3 `translate` misses killed by new tests. |
| `desktop/src/workspace_pane/console_policy.rs` | 50 / 44 / 3 / 3 / 0 | Misses are the three line-57 guard mutants, allowlisted under `pane_bounds`; the line-171 boundary mutant is allowlisted under `split_plan`. |
| `desktop/src/lotus_window/targeting.rs` | 8 / 6 / 2 / 0 / 0 | Absent-focused-session test added before the run. |
| `desktop/src/shared_host/request_policy.rs` | 24 / 17 / 7 / 0 / 0 | New unit tests added before the run. |

Equivalent mutants are listed in `xtask/mutants-allow.toml` by file
and function name; the listing granularity is the function, so each
entry names the single mutant it excuses and the tests kill the
rest. Current entries:

- `root_lock.rs`: `try_lock_impl` (`<` → `<=` differs only at the
  equality instant; the `cfg(not(unix))` body does not compile on
  Linux) and `<impl Drop for HostLock>::drop` (explicit `unlock()`
  is redundant with close-on-drop).
- `console_policy.rs`: `pane_bounds` (all three fault-guard
  `||` → `&&` mutants at line 57: every differing input is rejected
  by the model solver (negative/infinite/NaN extents —
  probe-verified) or has a zero extent, which the solver accepts
  but without two pane groups, so `pane_bounds` still returns
  `None`) and `split_plan` (common-scale `<` → `<=` at line 171:
  f32 ratio differences near 0.5 lie on a 2^-24 grid that never
  equals fl(1e-3)).
- `workspace.rs`: `Workspace::apply` (line 634 Auto-check mutant:
  model orientation never reaches the Snapshot) and
  `Workspace::remove` (line 707 focus comparison: layout always
  changes when a shown session is removed).
- `host_resolve.rs`: `expand_env` and `data_root_impl` — only
  their `cfg(windows)` bodies (Phase K); the non-windows bodies
  are test-killed.
