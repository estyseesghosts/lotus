Corrections: see `errata.md`. This record is preserved as written at `5ce3821`.

# Phase 5 release acceptance

Code under test: `2dabbc3` (`migration/silvestris-7085bc9a`). This record's
commit adds documentation only. Date: 2026-12-06.

## Environment

| Item | Value |
|---|---|
| OS | Fedora Linux, kernel `7.3.6-300.fc45.x86_64` |
| Display | Wayland session (`WAYLAND_DISPLAY=wayland-0`) with Xwayland (`DISPLAY=:0`); window checks forced the X11 backend |
| Rust | `rustc 1.100.0 (0ef1bc386 2026-11-09)`, Fedora `1.100.0-1.fc45` |
| Cargo | `1.100.0 (3acc79c0c 2026-11-05)` |
| GPUI | `6b720973027999bae402df23d469026f4cced988` |
| Silvestris | `cb3fd8a558d7fddc5791085959fd9d2a96ab65a0` |
| AZAHAR worker | `7b45415de5b95c8fd4f7f1835f5d8a1f98b70a65` (`integration`) |
| CITnLO worker | `64883d2940e01a4fc0a636274511dd6239598616` (`experimental`) |
| Desktop features | default `wgi`; Silvestris unconditional; `silvestris-ui` empty alias |

## Required commands

| Command | Exit | Result |
|---|---:|---|
| `cargo fmt --all -- --check` | 0 | clean |
| `cargo check --locked --workspace --all-targets` | 0 | workspace checked |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | 0 | no warnings from clippy; Cargo's `unused_dependencies` manifest notes remain warnings, not errors |
| `cargo test --locked --workspace --all-targets` | 0 | 498 passed, 0 failed, 26 ignored |
| `cargo test --locked --workspace --doc` | 0 | no doc tests |
| `cargo test --locked -p lotus-desktop --test responsive_controller --test input_routing` | 0 | 7 + 7 passed |
| `pwsh scripts/verify-pins.ps1` | 1 | 3 environmental failures, see below |
| `pwsh scripts/verify-silvestris.ps1` | 0 | 7 checks passed |

`verify-pins.ps1` failures:

- `azahar checkout`: `vendor/azahar` is an uninitialized submodule (the index
  still records `7b45415…`).
- `rust toolchain`: expected `1.98.1`; this host has Fedora rustc `1.100.0`
  and no rustup.
- `rust host`: expected `x86_64-pc-windows-gnu`; this host is
  `x86_64-unknown-linux-gnu`.

The other pin checks (submodule pointer, GPUI lock, Silvestris lock and
dependency form, model dependency) passed.

`cargo build --locked -p lotus-desktop --no-default-features --features wgi`
and the same with `--features xinput` both finished. Silvestris is an
unconditional dependency in both configurations; `xinput` is a Windows-only
gilrs backend, so only its build was exercised here.

## Ignored tests

26 tests are `#[ignore]`d, all for missing external assets or real user state:

- 25 tests need `LOTUS_NATIVE_WORKER`/`LOTUS_AZAHAR_WORKER` plus one or more
  of `LOTUS_FIXTURE`, `LOTUS_DEBUG_FIXTURE`, `LOTUS_VARIABLES_FIXTURE`,
  `LOTUS_SOURCE_FIXTURE`, `LOTUS_INPUT_FIXTURE`: 3 in `native_source_identity`,
  1 desktop unit test, 1 in `native_controller`, 13 in `native_inspector`,
  1 in `native_parity`, 1 in `native_recording` and 5 in `native_process`.
- 1 Discord test changes the signed-in user's real status.

`tests/fixtures/README.md` states no fixture content is committed. The host
also has no devkitARM and an empty `vendor/azahar`, so no fixture can be built
and the pinned workers cannot be rebuilt here (the tested worker binaries in
`build/dist` are used instead). These tests remain open under task 5.6.

## Linux package

Built from `target/release` at `2dabbc3` with `build/dist` worker binaries and
their manifests:

```sh
cargo build --locked --release -p lotus-desktop -p lotus-mcp -p lotus-cli
cargo metadata --locked --format-version 1 --filter-platform x86_64-unknown-linux-gnu > build/metadata.json
python3 scripts/package-linux.py --rust target/release --metadata build/metadata.json \
  --azahar <dir with ctr-worker-integration + lotus-build-manifest.json> \
  --citnlo <dir with ctr-worker-experimental + lotus-build-manifest.json> \
  --output <output> --version 0.1.4 \
  --appimagetool <appimagetool-1.9.1> --runtime <type2-runtime-20251108>
```

| Item | Value |
|---|---|
| Image | `LOTUS-v0.1.4-linux-x86_64.AppImage` |
| SHA-256 | `5eee886a750b15fc8a50cd54f94bbea93c9141a4d66db08f022673a221a7071c` |
| `release-manifest.json` source | `2dabbc369f0f9432dfe335e261e60191d644692e` |
| Minimum glibc | 2.44 |
| Silvestris | `cb3fd8a558d7fddc5791085959fd9d2a96ab65a0` |
| AZAHAR / CITnLO | `7b45415…` / `64883d2…` |
| Files hashed in manifest | 1055 |

Packaging tool hashes matched the script's pins
(`ed4ce84f…` appimagetool, `2fca8b44…` runtime).

## Packaged and Linux acceptance

`tests/test_appimage.py` passed: name, checksum, every manifest file hash,
Silvestris font and artwork inventory, both worker pins and backend
identities, `ldd` closure, launch from a path with spaces, `ctr-cli --help`,
MCP `initialize`, a visible window, `ctr-worker --self-test` and
`tests/test_native_protocol.py` for both workers, and no files outside the
data directory.

`xwininfo` is not installed on this host. The test's window witness was a
56-line Python `xwininfo` equivalent using `libX11` through ctypes; it prints
the X window tree with `WM_NAME` values and was placed on `PATH` for the run.
It queries the live X server; the test itself was not modified.

| Test | Result |
|---|---|
| `tests/test_packaged_appdir.py` (packaged binaries, mock native) | passed |
| `tests/test_package_linux.py` | passed |
| `tests/test_apprun.py` | passed |
| `tests/test_build_config.py` | passed |
| `tests/test_shared_desktop_linux.py` (4 clients, packaged desktop, mock native) | passed |
| `tests/test_shared_desktop_gestures.py` (X11, packaged desktop) | passed |
| `tests/test_host_ownership.py` (packaged `lotus-mcp`) | passed |

The shared-desktop run proved one host per root, a session visible across
clients, two clients attached to distinct investigations, detach isolated per
connection, activation by a second launch, stale-socket recovery after
`SIGKILL`, reacquisition, and a prompt refusal while an isolated `--mcp-stdio`
host owns the root. The gesture run proved Ctrl+B under a competing workspace
commit, `WM_DELETE` minimizing without stopping the host, activation restoring
`WM_STATE Normal`, and Ctrl+Shift+Q stopping host, worker and both bridges.

## Acceptance matrix

| Scenario | Outcome in this record |
|---|---|
| Four themes and all eleven toolbar commands | Command dispatch, Stop confirmation and inspector opening are covered by the passing `shared_commands` tests. Theme captures at 720/1000/1280 are archived in `evidence/toolbar` and the phase 3 report; they were not re-captured at `2dabbc3`. |
| Scale, switch and restart | Scale/restart unit tests pass; archived captures are in `evidence/scaling`. Not re-captured. |
| A selected, B displayed | Workspace, inspection and responsive-controller tests pass, including stale-epoch and reset-during-inspection cases. No new screenshots. |
| Two sessions and competing writers | Session card-clone, workspace and supervision tests pass. No new screenshots or ratios. |
| Preview isolation | `tiled_sessions_preview_independently_while_one_stalls`, `a_stalled_preview_and_inspector_do_not_delay_the_next_selection` and `a_stalled_selected_worker_never_freezes_the_window_or_its_siblings` pass. |
| Both launch orders on each OS | Linux: desktop-first and bridge-first→desktop-activation both passed. Windows: **open**, no Windows host. |
| Storage and assets | Same-root refusal with artifact bytes intact, release after owner death, alias refusal, and missing-directory creation tests pass. Approved/revoked asset retention is covered by the asset-catalog and settings tests. |
| Desktop workload | Two-worker shared host, inspector, workspace mutation, window close and Quit passed. A full Settings/file-chooser workload with restored live placements was **not executed**. |

## Open items

- Windows builds, WGI/XInput runtime selection, Windows portable package,
  Windows window/focus/idle tests and the Windows acceptance matrix are
  **unexecuted**: this host has no Windows system, no rustup and no MinGW.
- The `linux.yml` Rust steps are mirrored by the commands above. Its native
  submodule/build steps and all `windows.yml` steps were not run: the submodule
  is uninitialized and there is no Windows host.
- Native fixture tests (unavailable variable location, bounded recursive type
  through the fixture, failed content load, native preview, real-worker
  screenshots and debugger acceptance) are **unexecuted**: no approved
  `.3dsx`/ELF fixtures, no devkitARM, no `vendor/azahar` checkout.
- `tests/test_windowed_mcp.py` and `tests/test_control_backpressure.py` need
  a real guest fixture and remain **unexecuted**.
- The native `lotus_capture_image` 2×/3×/4× path was not exercised on a real
  worker: the mock native ignores `scale`, so `tests/test_mcp_native.py` passes
  at 1× and stops at its 2× dimension assertion. This is a mock limitation, not
  a product result.
- The visual rows above are archived evidence from earlier phases, not new
  captures on `2dabbc3`. The epic exit therefore remains open until the
  Windows and fixture runs are executed on suitable hosts.

## Recovery revision

Tag `silvestris-rollback-741f45a` (`36deaa6^`) is the last revision with the
legacy renderer. It checks with:

```sh
cargo check --locked -p lotus-desktop --no-default-features --features wgi
```

and builds for recovery with:

```sh
cargo build --locked --release -p lotus-desktop --no-default-features --features wgi
```

In that configuration `cargo tree` has no `silvestris` renderer dependency;
only the always-required `silvestris-tiling-model` remains.
