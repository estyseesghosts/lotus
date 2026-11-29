# Silvestris ownership in Lotus

Lotus consumes one exact, clean Silvestris revision. There is no private
patched vendor build: `crates/desktop/Cargo.toml`, `config/pins.toml`,
`Cargo.lock` and the verification scripts all identify the same SHA. The
current pin is `ff4bd648bffb97d21d79685a10c2d0d9d713dc89`; GPUI stays at
`6b720973027999bae402df23d469026f4cced988` and the toolchain at 1.98.1.
Release packaging generates its corresponding-source snapshot from that pin;
it does not edit a vendored tree in place.

The default `silvestris-ui` build uses the framework for window chrome,
navigation and controls. The `--no-default-features --features wgi` rollback
renderer keeps its own palette, toolbar, status strip, settings host and
native file prompt. This document describes the default build; the rollback
is intentionally a separate path and is not retargeted at the new pin.

## What Silvestris owns

* **Window chrome and roles.** Main and the three secondary windows use
  `WindowRole::Document`; Settings uses `WindowRole::Preferences`. Each
  render root renders `WindowFrame` with the same role. Lotus explicitly
  restores its measured default and minimum sizes over the framework's
  generic role minimum. Settings keeps origin-only persistence and
  content-driven size. Windows `ensure_visible` remains in `main.rs`.
* **Main toolbar.** `lotus_window/shared_toolbar.rs` declares
  `silvestris::toolbar::Toolbar` items from the existing `CommandRegistry`.
  Command IDs, shortcuts, enabled/checked state and target/epoch identity
  stay in `SharedCommands`; measurement, priority overflow and theme
  presentation belong to the toolbar. Customization is explicitly off.
  A small wrapper carries Lotus's `lotus-unified-toolbar` geometry selector;
  the framework supplies the height.
* **Status strip.** `lotus_window/shared_status.rs` formats Lotus's session,
  host, telemetry and MCP strings as `BottomBarStatus` items mounted with
  `WindowFrame::bottom_bar_component`. Telemetry values, expansion policy
  and `TELEMETRY_DETAILS_HEIGHT` remain Lotus-owned.
* **Settings host.** One `PreferencesHost` entity owns outer navigation,
  overview, selection, measurement and scroll. Categories come from the
  existing three bands and `Group` enum and are declared once per target.
  The pane callback converts a pane id to `Group` safely and calls Lotus's
  one pane builder. Target, search and the "Settings for:" scope remain
  application-owned: they are a plain header in the content area because
  `PreferencesHost` has no public search/scope slot at this pin. Switching
  target rebuilds the host and restores the selected group; switching theme
  keeps the same host and selection. `fit_size`/`fit_pending` are gone.
* **Typed artwork.** Generic toolbar commands use Silvestris `TemplateImage`
  roles in the 19 px template slot. Generic source-list row actions use
  `TemplateImage` in Aqua and `GeistCommandIcon` in Geist through
  `CommandGlyph`; rows with no honest small framework role keep typed Lotus
  domain silhouettes. Settings categories use Silvestris artwork: a full-colour
  `PictorialImage` in Aqua and the matching `GeistPictogram` in Geist. Only the
  two categories with no honest framework role (saved sessions and debugger
  tracing) keep Lotus silhouettes in the same 32 px slot. `docs/44-lotus-icon-inventory.md`
  records every `Icon` variant, call site and classification; rollback-only
  variants are deliberately retained. No Silvestris raster asset is copied into
  Lotus; packaging carries the pinned dependency's font and artwork notices,
  including Geist Sans OFL and the Aqua raster provenance.
* **Window-control placement.** One typed `WindowControlSide` preference
  lives in the `silvestris` metadata object in `desktop.json`, defaulting to
  `Right`. `ui_framework::initialize` reapplies it through Silvestris runtime
  state. Global → General mounts `WindowControlsSetting`; its callback only
  reports a side, and the Lotus setter stores and applies it once. Aqua
  ignores the value. Native macOS buttons cannot be repositioned.
* **Open panel.** File > Open uses `OpenPanel::run_modal` with one
  `StdFsProvider` per panel session and Lotus's `open-content` panel-state
  preference through a small `PanelStateStore` adapter. Files only, no
  directories, no multi-select, no invented extension allowlist beyond the
  existing `.3dsx` authority in `Supervisor::approve_local_asset`. The
  callback re-resolves `SessionTarget` (id/creation/epoch) and control
  permission before dispatching Load. Cancellation performs no load.
  Typed Go to Folder (Cmd-Shift-G on macOS, Ctrl-L elsewhere) is implemented
  by the pinned framework through provider-owned resolution and completion;
  Lotus consumes it and deliberately does not reimplement a private copy.
  Upstream also owns durable last-directory persistence in `PanelState`;
  Lotus still passes an explicit home start directory, which takes precedence
  by design, and keeps its own preference adapter for the other panel choices.

## What Lotus still owns

Guest-input isolation and reserved Space/period keys; `SessionTarget`
identity and epoch validation; workspace, tile and divider policy; the
settings registry and storage format; Settings origin persistence;
debugger domain panels and their domain-specific icons; PICA preview and
texture rendering; native worker/host orchestration; and the rollback
renderer.

Command-binding contexts are the application's `LotusCommands`; Silvestris
appends its `!SilvestrisText` isolation for the whole text-editing family.
The Stop/Reset confirmation is keyboard-modal at Lotus's dispatch boundary
until it is routed through a framework modal session. No document lifecycle,
undo manager, split policy, drag-and-drop, command palette or Save panel was
adopted.

## Verification

See `docs/41-silvestris-migration-record.md` for the pin, before-state
manifest and compatibility decisions, and `docs/43-silvestris-acceptance.md`
for the final gate results and the list of natively untested behaviors.
