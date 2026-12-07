# Test tooling: acceptance, coverage and mutation testing

`cargo xtask` owns the test entry points. This record says what each one
runs, what counts as a pass, and what this host could not run.
Toolchain for every recorded run: `rustc 1.98.1 (48a229cea 2026-09-01)`,
host `x86_64-unknown-linux-gnu`, `RUSTUP_TOOLCHAIN` unset. **Verified
compiled**: the commands below were built and exercised on that host;
**source inspected** marks harness arguments read from each script.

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

**Not run on this host:** `cargo-mutants` is not installed, so
`cargo xtask mutants` prints `install: cargo install cargo-mutants` and
exits 1. No survivors are known yet and `xtask/mutants-allow.toml` does
not exist; G4 drives unexplained survivors to zero.
