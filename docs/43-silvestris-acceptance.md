# Silvestris migration acceptance

Final gate run on Windows 11, GNU host, 2026-11-29.

## Exact revisions

* Lotus: branch `migration/silvestris-7085bc9a`, based on
  `bfdf8576f81abf1b035fdd72bb194d7f1d8ade50`.
* Silvestris: `8f9677c6d165ab3c8766f38fe0f9b3716672debd` (exact git rev, one
  shared GPUI revision; no vendor path dependency).
* GPUI: `6b720973027999bae402df23d469026f4cced988`.
* Rust: `1.98.1-x86_64-pc-windows-gnu`.

## Static and build gates

| Gate | Result |
| --- | --- |
| `cargo fmt --all -- --check` | pass |
| `cargo clippy --locked -p lotus-desktop --all-targets -- -D warnings` | pass |
| `cargo test --locked -p lotus-desktop --lib` | 121 passed, 0 failed, 1 ignored |
| `cargo build --locked -p lotus-desktop` | pass |
| `cargo build --locked -p lotus-desktop --no-default-features --features wgi` | pass |
| `pwsh scripts/verify-pins.ps1` | pass (one GPUI rev, exact Silvestris rev) |
| `pwsh scripts/verify-silvestris.ps1` | pass (clean pinned checkout, one GPUI rev) |
| `python tests/test_settings_window.py <exe> <worker> <fresh dir>` | pass (Ctrl+, x3, Esc, origin restore, WM_CLOSE) |
| `python tests/test_window_visible.py <exe>` | pass (hidden-start window is visible) |

The full desktop suite includes GPUI mock tests for all four themes:
direct command availability at 1280 px, measured overflow activation at the
minimum width (a hidden command is invoked through the overflow menu and must
reach the same registry handler), priority order (essential commands stay
direct while Zoom/Screens spill first), bottom-bar/chrome boundaries, window
control persistence, `PreferencesHost` navigation/pane content, Settings
search and target scope, typed artwork painting, and guest-key isolation for
focused text, controls and toolbar buttons.

Task 7 adds an explicit per-variant icon inventory (`docs/44-lotus-icon-inventory.md`)
with every call site and build context. Generic source-list row actions now
resolve to Silvestris `TemplateImage`/`GeistCommandIcon` roles through
`CommandGlyph`; the three Lotus-owned domain rows (card settings, primary
start, side-by-side tiling) keep typed silhouettes because no small monochrome
framework role names them honestly. No rollback-only `Icon` variant was
deleted. A matrix test covers the toolbar items, disabled and checked states
in all four themes, and a small-control test paints each generic role in both
theme families. Packaging staging was exercised against the pinned checkout:
44 Aqua raster masters are present and `aqua-icons.md`, `geist-icons.md` and
the Lucide `LICENSE` are staged into the release licence directory. The same
check was repeated after the pin advance and reported the new exact revision
with the identical 44 masters and provenance files. The Windows GUI gates were
also repeated at the new pin: `test_settings_window.py` passed (Ctrl+, x3,
one window, Esc close, origin restore and WM_CLOSE) and
`test_window_visible.py` passed. A clean corresponding-source archive was
generated with `scripts/archive-source.py` at the new pin (103 MB).

Task 11 adds `MemoryProvider` Open-panel acceptance tests at the exact pin:
all three views (Icons/List/Columns) selectable from the toolbar with one
shared selection, the 560×360 minimum keeping the toolbar and button row
inside the content area, cancellation never accepting a selection, and the
last-used view restored from a `PanelStateStore` on the next invocation.
Further tests prove the icon view uses multiple columns at the 560 px minimum
instead of the old one-column stack, that navigating deeper in Columns opens a
new branch column and keeps the activated folder in `visible_ids`, and that
`StdFsProvider` exposes Windows drive/Home or Linux File System/Home places
whose opaque ids the same provider can resolve. Lotus's own stale-target rule
is a named helper (`open_target_is_current`) tested against replaced id,
creation time, epoch, stopped state and missing sessions so a delayed modal
result cannot retarget a new guest.

A Linux cross-check from Windows with
`cargo check --locked -p lotus-desktop --target x86_64-unknown-linux-gnu`
could not run because `x86_64-linux-gnu-gcc` is not installed on the Windows
host. The Linux gate was instead run natively in a Fedora44 WSL distro from a
clean copy of this checkout at the exact pin (Fedora's Rust 1.99.1, since
rustup/1.98.1 is not installed there):

| Linux gate (Fedora44 x86_64) | Result |
| --- | --- |
| `cargo check --locked -p lotus-desktop` | pass |
| `cargo check --locked -p lotus-desktop --no-default-features --features wgi` | pass |
| `cargo build --locked -p lotus-session --bin lotus-mock-native` | pass |
| `cargo test --locked -p lotus-desktop --lib` | 119 passed, 0 failed, 1 ignored |

These Linux gates were repeated after the pin advance against the exact
`018e4dd…` revision and passed with the same counts. The first Linux test run
had three failures, both before and after the bump, all from the missing
`lotus-mock-native` worker prerequisite; building that binary made all Linux
tests pass.

For the Linux AppImage gate, the two pinned packaging tools were downloaded
and hash-verified against `scripts/package-linux.py::TOOLS`:
`appimagetool-x86_64.AppImage` sha256 `ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0`
and `runtime-x86_64` sha256 `2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d`.
Assembly itself was blocked on this Windows host: `package-linux.py` requires
two native `ctr-worker` builds whose manifests match the exact Azahar
integration (`7b45415d…`) and experimental (`64883d29…`) pins, and no Linux
worker build existed in this checkout (the only prebuilt worker was a Windows
CITnLO build from an older commit). Phase 4 later built both backends on the
Linux host and assembled the AppImage. macOS native caption behaviour likewise
could not be exercised on this Windows host.

The Windows package gate was attempted end to end. A release build of
`lotus-desktop`, `lotus-mcp` and `ctr-cli` succeeded, metadata was generated
with `cargo metadata --locked --format-version 1`, and
`python scripts/package-windows.py rust --binary-dir target/release --metadata … --output … --dll-dir <MinGW bin>`
completed with status 0. Its `rust-build.json` records the exact Silvestris
revision, 44 Aqua raster masters, the three staged artwork provenance/licence
documents and only system DLL imports. This gate exposed a real regression
from the migration: `package_silvestris.py` still required all ten Lotus
`prefs/*.svg` files inside the executable even though generic settings
categories now use upstream artwork. The check now requires only the assets
the portable build still embeds (`sessions.svg`, `debugging.svg`); `lotus.png`
remains the AppDir icon and a rollback-renderer asset. The shared-shell
migration later made the legacy render path dead in a `silvestris-ui` build, so
`lotus.png` is not embedded there; phase 4 corrected that assertion in
`ea740f1`.

Full portable assembly was blocked at phase 3 by native prerequisites:
`assemble` requires `ctr-worker` builds whose manifests match the exact Azahar
integration (`7b45415d…`) and experimental (`64883d29…`) commits, and this
checkout had no Linux worker build. Phase 4 built both pinned workers on the
Linux host and assembled and accepted the real AppImage; see
[51](51-silvestris-0.2.1-shared-host-and-assets.md) and
[the AppImage evidence](silvestris-0.2.1/evidence/shared-host/appimage.log).
The source archive is generated from the clean checkout by
`scripts/archive-source.py` and was verified to contain the pinned fonts and
notices.

## Presentation and persistence gates

* Window roles: Main and all three secondary windows open as
  `WindowRole::Document` with explicit legacy default/minimum sizes;
  Settings uses `WindowRole::Preferences` with origin-only persistence.
  Render roots use matching `WindowFrame` roles.
* Toolbar and bottom bar: command-backed items from the shared registry;
  priorities move Zoom/Screens/Step to measured overflow at 720 px; details
  toggle remains local to Lotus and telemetry values are unchanged. Geometry
  tests derive expected boundaries from the framework's measured toolbar and
  status bar rather than old hardcoded metrics.
* Settings: one `PreferencesHost` owns navigation and measurement. Aqua
  overview/pane and Geist sidebar presentation are framework decisions;
  search and target scope remain a Lotus header. Tests cover search filtering,
  target switching, field validation, appearance selectors and theme changes
  with Main and Settings open.
* Artwork: Settings categories use upstream `PictorialImage` in Aqua and
  `GeistPictogram` in Geist; only sessions and debugging keep Lotus
  silhouettes. All ten categories paint in all four themes in a GPUI test.
* Preferences: missing `window_control_side` defaults to `Right`; unknown
  fields survive; malformed values disable saving without overwriting the
  file. Theme family, appearance and control side persist independently.
* Window controls: the typed preference is applied through Silvestris runtime
  state at startup and from `WindowControlsSetting`; Aqua ignores the value.

## File Open, input and modal gates

* File > Open runs `OpenPanel::run_modal` over one `StdFsProvider`, with files
  only, no directories, no multi-select and no new extension allowlist.
  `PanelStateStore` is adapted over Lotus's `open-content` preference.
* The result callback re-resolves `SessionTarget` (id, creation time, epoch)
  and current control permission before dispatching Load; stale targets are
  rejected and cancellation does nothing.
* `Ctrl+O` and the File menu dispatch through the same path. The rollback
  build keeps the native GPUI picker.
* The confirmation sheet is keyboard-modal: global commands and the root
  guest key handler yield to it, and Escape closes it and restores focus.
* Command shortcuts use `LotusCommands` with Silvestris's `!SilvestrisText`
  isolation, so focused text surfaces keep their editing keys.

## Captures

Before-state captures are under `runs/silvestris-before/` and are comparison
evidence only. Final GUI captures are under `runs/silvestris-after/`. They are
inspected for major-surface regressions, not treated as pixel goldens.

## Known upstream/deferred items

* Typed Go to Folder is no longer deferred at this pin: the framework
  implements Cmd-Shift-G/Ctrl-L entry with asynchronous provider resolution and
  completion, plus durable last-directory persistence. Lotus consumes it and
  adds no private path-entry implementation. The older SHA still referenced in
  the user-owned migration-plan document is superseded by this pin; that
  document is intentionally left untouched. Upstream still defers file-panel
  drag and drop and Spotlight search.
* The Stop/Reset confirmation remains a Lotus-owned modal boundary until it is
  routed through a Silvestris modal session.
* Native live-worker HID timing, mixed DPI, macOS native caption buttons and
  the Linux package path were not exercised in this environment; they are not
  claimed as verified by this report.
