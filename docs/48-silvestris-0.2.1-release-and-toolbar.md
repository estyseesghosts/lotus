# Silvestris 0.2.1 phase 1: release and toolbar

Final report for phase 1 of the Silvestris 0.2.1 migration. Each task below is
one commit on `migration/silvestris-7085bc9a`; the following tasks use the
previous task's passing build as their baseline.

## Exact controls

| Item | Revision |
| --- | --- |
| Lotus baseline | `c4dce4936d4bd135bb0612143226faff8acec603` |
| Silvestris baseline pin | `8f9677c6d165ab3c8766f38fe0f9b3716672debd` |
| Silvestris target (`v0.2.1`) | `cb3fd8a558d7fddc5791085959fd9d2a96ab65a0` |
| GPUI | `6b720973027999bae402df23d469026f4cced988` |
| Rust pin | `1.98.1`, host `x86_64-pc-windows-gnu` |
| Observed host | Linux `x86_64-unknown-linux-gnu`, `rustc 1.100.0`, `cargo 1.100.0` |

The pinned `1.98.1` toolchain is not installed on this host and there is no
`rustup`; the system `1.100.0` satisfies Silvestris's `rust-version = "1.98"`
minimum. Every result below is therefore **verified compiled on Linux
1.100.0**, not on the pinned toolchain. The Windows host checks in
[`docs/47-toolbar-pictogram-acceptance.md`](47-toolbar-pictogram-acceptance.md)
remain the historical comparison and are not superseded.

## Task 1.1 baseline

Run at Lotus `c4dce49`, Silvestris `8f9677c`, GPUI `6b72097`, default desktop
features (`wgi`, `silvestris-ui`), Silvestris features `std-fs` plus its default
`full` and `all-fonts`.

Prerequisites: `cargo build --locked -p lotus-session --bin lotus-mock-native`.
Cargo 1.100 uses the build-dir layout, so unit and integration test executables
live under `target/debug/build/lotus-desktop/<hash>/out/` and their
`current_exe().parent().parent()` is not `target/debug`. The integration helpers
accept `LOTUS_MOCK_NATIVE`; the three unit tests that hard-code the profile
directory need the worker beside the test executable. Without the worker the
baseline is:

| Check | Without worker | With worker |
| --- | --- | --- |
| `cargo test --locked -p lotus-desktop --lib` | 121 passed, 3 failed, 1 ignored | 124 passed, 0 failed, 1 ignored |
| `cargo test --locked -p lotus-desktop --test responsive_controller` | 0 passed, 7 failed | 7 passed, 0 failed |
| `cargo test --locked -p lotus-desktop --test input_routing` | 0 passed, 6 failed | 6 passed, 0 failed |

All 16 pre-worker failures are `worker: .../lotus-mock-native: No such file or
directory`; they are environment failures, not code failures, and are not used
as a comparison baseline. The runs use an isolated temporary store per test.

The rollback build (`--no-default-features --features wgi`) and the screen spike
are covered in tasks 1.2 and 1.4.

### Baseline captures

`tools/capture_toolbar_matrix_linux.py` is the X11 counterpart of the
Windows-only `tools/capture_toolbar_matrix.py` (`ctypes.windll`,
`GetDpiForWindow`, `PrintWindow`). It forces `GPUI_X11_SCALE_FACTOR=1` so the
resize arguments are GPUI logical pixels, uses an isolated preference file per
theme, and captures only the launched window. Four themes at 1280×880,
1000×880 and 720×560 are in
[`docs/silvestris-0.2.1/evidence/baseline/`](silvestris-0.2.1/evidence/baseline).

```sh
python tools/capture_toolbar_matrix_linux.py <out-dir> target/debug/lotus-desktop
```

The Windows matrix invocation is unchanged:

```powershell
python tools/capture_toolbar_matrix.py <out-dir> target/debug/lotus-desktop.exe
```

This Linux run exercises layout, rendering and the live X11 window. It does not
establish Windows key delivery, Windows caption behaviour or Linux compositor
focus; those remain separate checks.

## Audit scenarios carried forward

These failing scenarios are recorded here with their owning phase. None is
claimed fixed in phase 1; each fix lands with a regression test.

| Scenario | Owner |
| --- | --- |
| Single-session identity | Phase 3 |
| Screens | Phase 3 |
| Routing | Phase 3 |
| Stale gestures | Phase 3 |
| Out-of-order publication | Phase 3 |
| Rendered diagnostics | Phase 3 |
| Modal epoch | Phase 3 |
| Fit | Phase 3 |
| Configuration | Phase 4 |
| Authorization | Phase 4 |
| Storage | Phase 4 |
| Lifecycle | Phase 4 |

Race regressions must use explicit synchronisation or a controllable fake, not
a timing-dependent run.
