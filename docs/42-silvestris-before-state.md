# Silvestris migration before state

Evidence captured before the dependency move. Lotus `bfdf8576f81abf1b035fdd72bb194d7f1d8ade50`
used the patched `vendor/silvestris` tree `a1b78ec5d62d9f4472b8d6af7f901d6706555316`
(base `d1db8f0c6cbe80e80fb1dfebbb5c78990d2b9265`) with GPUI
`6b720973027999bae402df23d469026f4cced988` and Rust 1.98.1. Screenshots below are
comparison evidence only; none are goldens.

## Static and test results

Results are recorded verbatim in `runs/silvestris-before-checks.log` (captured on
Windows, GNU host). Commands:

1. `cargo fmt -p lotus-desktop -- --check`: pass.
2. `cargo clippy --locked -p lotus-desktop --all-targets -- -D warnings`: pass.
3. `cargo test --locked -p lotus-desktop`: 103 passed, 3 failed, 1 ignored.
4. `cargo build --locked -p lotus-session --bin lotus-mock-native`, then the Rust
   suite again: the three failures were only the missing mock worker executable
   `target/debug/lotus-mock-native.exe`, so they are an environment prerequisite,
   not a product regression.
5. `cargo fmt --all -- --check`: fails inside the vendored Silvestris tree, which
   predates this migration and is not formatted to the Lotus rustfmt settings.
   The Lotus crates themselves pass check 1.

No test was deleted or skipped to obtain a pass. The Python window/settings
tests need a live packaged desktop and worker binaries; their runnable status is
recorded in the log and in the final acceptance report.

## Window and theme captures

Captures are under `runs/silvestris-before/` and were taken from the default
`silvestris-ui` build with `scripts/run-silvestris-preview.ps1`, which isolates
`LOTUS_DESKTOP_PREFERENCES` in `target/lotus-preview`. All captures are client
area only, at 96 DPI, 1280x880 or 720x560 logical pixels.

* Main at 1280x880: `aqua-light-01`, `aqua-dark-01`, `geist-light-01`,
  `geist-dark-01`.
* Main at 720x560: the `-07` frame in each theme.
* Settings in every theme: the `-03` frames (1280x880) and `-06` frames
  (720x560). The `-04`/`-09` frames show Main with Settings open.
* Escape closes Settings and returns to Main: the `-05`/`-10` frames.
* `geist-dark-11` through `-14` cover the Ctrl+O attempt with no host. With a
  real mock-worker session, `py-open-picker/open-picker-01-open.png` shows the
  native Windows picker, `windows-after-ctrl-o.json` records the `Open` window,
  and the transcript plus `py-open-picker.log` show Escape closing it without
  changing the session list.
* Sidebar/inspector visibility, telemetry expansion, source drag, focus and
  theme switching while both windows are open are covered by the passing GPUI
  mock tests named in `runs/silvestris-before-checks.log`.

`python tests/test_settings_window.py target/debug/lotus-desktop.exe
target/debug/lotus-mock-native.exe runs/silvestris-before/py-settings` passed
(Ctrl+, x3 yields one Settings window; Escape and WM_CLOSE save bounds;
reopening restores the saved origin). `python tests/test_window_visible.py
target/debug/lotus-desktop.exe` passed. Their output is in the matching logs.

Window-only `PrintWindow` captures exclude native OS dialog chrome. The picker
was verified from its real top-level `Open` window and from cancellation
behavior, not from a golden image.

## Not exercised

Native worker/HID behavior, live guest sessions, macOS native caption buttons,
Linux window-manager gestures and mixed-DPI rendering are not inferable from
mock GPUI tests or from this Windows capture set. Investigations, Regression
History and Record Test were not opened through the GUI during baseline: their
Actions-menu entries need a live host and pointer-driven menu navigation. The
record-test window is rendered in all four themes by the passing GPUI test
`record_test_window::tests::the_window_renders_a_recording_and_edits_its_export_in_every_theme`.
