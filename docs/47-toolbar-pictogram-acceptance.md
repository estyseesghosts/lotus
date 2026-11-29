# Toolbar and session-sidebar pictogram acceptance

Final report for `lotus_toolbar_pictograms_migration_plan.md`. All claims below
were run on Windows 11, GNU host, Rust `1.98.1-x86_64-pc-windows-gnu`.

## Exact revisions

| Item | Revision |
| --- | --- |
| Lotus | `31e1bd8` layout on `migration/silvestris-7085bc9a`; artwork implementation `b36467b`, reproduction tooling `aec9ef5`, `d85044b`, `2f29ab6`, `b914eb8`, `d0ecc23`, `4ed90b7` |
| Silvestris | `8f9677c6d165ab3c8766f38fe0f9b3716672debd` on `lotus-toolbar-pictograms` |
| GPUI | `6b720973027999bae402df23d469026f4cced988` |
| Baseline | `0c370ef9a53426f5e65e92d55d86271a874bb990` |

The plan's revisions were re-fetched before implementation and matched. The
Silvestris pin moved three times by explicit, recorded commits; see
`docs/46-toolbar-pictogram-artwork.md`. No user-owned plan document was edited.
The last move adds an explicit `Role::Button` and `aria_label` to the pictorial
pop-down, closing the Task 17 assistive-name requirement.

## Gates

| Gate | Result |
| --- | --- |
| `cargo fmt --all -- --check` | pass |
| `cargo clippy --locked -p lotus-desktop --all-targets -- -D warnings` | pass |
| `cargo test --locked -p lotus-desktop --lib` | 126 passed, 0 failed, 1 ignored |
| `cargo check --locked -p lotus-desktop` | pass |
| `pwsh scripts/verify-pins.ps1` | pass |
| `pwsh scripts/verify-silvestris.ps1` | pass (at the new exact pin) |
| Focused Silvestris tests at `8f9677c…` | pass: `toolbar` 2, `toolbar_artwork` 10, `icons` 9, lib 185 |
| Silvestris full suite at `8f9677c…` | not run to completion: unrelated `save_panel` tests stall in this Windows session; no failure observed in completed targets |
| `python tools/capture_shortcut_parity.py` | pass on the live `--mcp-stdio` desktop with real `keybd_event`: Ctrl+I toggles Inspector, Ctrl+B closes Sessions, Ctrl+, opens LOTUS Settings |
| `python tests/test_settings_window.py` / `test_window_visible.py` | not rerun; the live shortcut parity run above exercises the same real-key Settings path |

The rollback `--no-default-features --features wgi` path was not rebuilt in this
round; it does not consume the new toolbar or sidebar artwork.

## Tests added or updated

* `shared_toolbar.rs`: eleven unique slot ids in four ordered groups, with the
  exact within-group and between-group order; direct items stay a prefix at
  constrained widths; overflow moves whole trailing groups and its menu entry
  dispatches through the existing `CommandRegistry`; no direct item overlaps the
  overflow control at 720 px; the four-theme artwork matrix still proves every
  item mounts and a disabled command stays inert.
* `shared_commands.rs`: the new Stop opens the existing keyboard-modal
  confirmation sheet and cancels safely; Debugger opens `Panel::Commands`
  through the existing registry command; Run/Pause keep one command id while the
  descriptor label follows telemetry.
* `shared_navigation.rs`: explicit `StatusArtwork` mapping covers every
  `SessionState` plus an offline card; row actions keep their semantic keys and
  exact labels; existing drag, selection, epoch and permission tests pass.
* Upstream Silvestris: pictorial pop-down opens one menu and dispatches its
  command in all four themes; new Geist roles round-trip through the generated
  table; compact pictorial element mounts in a sized slot.

## Visual matrix

All captures are window-only PNGs with isolated preference files and logical
pixel sizes. `runs/` is gitignored; the tools below reproduce every image from
the pinned revisions.

1. `python tools/capture_toolbar_matrix.py <out-dir> target/debug/lotus-desktop.exe`
   launches each theme with `--theme` and captures the full workspace at three
   widths. Baseline `runs/toolbar-pictograms-baseline/` and final
   `runs/toolbar-pictograms-after/` each hold
   `{aqua-light,aqua-dark,geist-light,geist-dark}/main-{1280,1000,720}.png`.
2. `python tools/build_toolbar_contact_sheets.py <out-dir> <pinned-silvestris-checkout>`
   composes artwork sheets from the exact pinned assets and the generated Geist
   geometry. `runs/toolbar-pictograms-contact/contacts/` holds
   `toolbar-roles.png` (eleven roles, two families, enabled/disabled/selected/
   pressed), `sidebar-compact-sizes.png` (16/18/20 px at 100/125/150/200 %, with
   18 px chosen), `power-variant-overlay.png` (green master, amber and red
   variants, with a changed-pixel-only mask), `sidebar-status-matrix.png`
   (offline, starting, idle, paused, running, stopped and crashed rows in all
   four themes) and `toolbar-focus-states.png` (rest, hover, focused, pressed
   and disabled in all four themes). `report.json` records the exact
   per-variant pixel counts and alpha equality.
3. `python tools/capture_toolbar_states.py <out-dir>` drives real sessions
   through the local MCP surface. `runs/toolbar-pictograms-states/` holds nine
   states (`playing`, `paused`, `idle`, `stopped-card`, `hover-step`,
   `sidebar-idle-baseline`, `sidebar-action-hover`, `actions-menu`,
   `overflow-menu`) in each of the four themes, plus `report.json`. The two
   sidebar captures share one static idle session: the baseline parks the
   pointer over empty workspace and the hover capture moves it onto the idle
   row's Create Secondary action, so their diff isolates real hover feedback.
 4. `python tools/capture_shortcut_parity.py <out-dir> [exe] [worker]` launches
   the real desktop with `--mcp-stdio`, verifies the window is foreground, and
   sends real `keybd_event` chords. `runs/toolbar-shortcut-parity/` holds
   `ctrl-i-inspector.png`, `ctrl-b-sidebar.png`, `ctrl-comma-settings.png` and
   `report.json`, with effects confirmed against the authoritative preference
   file and the real "LOTUS Settings" window title.

Reviewed observations:

* Aqua at 1000 and 1280: 32 px full-colour pictograms with labels below, no
  rectangular push-button wall. The four categories are evenly spaced by three
  flexible spaces: Session far left (Open/Run/Stop/Step), Display centre left
  (Screens/Zoom), Panels centre right (Sidebar/Inspector), App far right
  (Debugger/Actions/Settings). The eleven-item order is unchanged.
* Geist at 1000 and 1280: 36 px monochrome strip with 16 px symbols and labels
  beside; the same four evenly spaced groups; no Aqua raster or label-below
  envelope.
* At 720 both families keep the two edge groups direct: Session on the left and
  Debugger/Actions/Settings on the right. The centre groups move to the
  labelled overflow; the overflow capture shows the hidden "Panels" submenu,
  and the mock tests prove group-atomic hiding, order preservation and registry
  dispatch. `runs/toolbar-spacing-after/` holds the post-layout matrix.
* Live state captures confirm the descriptor and pictogram stay in sync: the
  playing row shows Pause with a green power pictogram, the paused row returns
  to Run with an amber pictogram, the idle row is amber, and the offline card
  uses PowerOff. The sidebar action icons are compact and unframed at rest.
* `sidebar-action-hover.png` is a live app capture, not a composite: in all four
  themes the idle row's Create Secondary pictogram shows its hover treatment and
  a real "Create Secondary from Card" tooltip. `sidebar-idle-baseline.png` holds
  the same static session with the pointer parked over empty workspace; the
  sidebar-region diff is local to that action and tooltip, so the hover is
  measured rather than assumed. Aqua uses its coloured compact pictogram and
  Geist its monochrome icon, with no gradient button wall in either.
* The Actions capture opens exactly one real pop-down with the existing Lotus,
  File, View, Session, Debug, Window, Help menu tree. At 720 px the overflow
  chevron opens the hidden centre group ("Panels"); both edge groups remain
  direct.
* The contact sheet confirms Inspector (document lens) and Debugger (bug) are
  distinct silhouettes, Actions uses the wrench, and the power variants keep one
  identical silhouette. `report.json` records 24,816 recoloured pixels and
  byte-identical alpha for both variants.
* `sidebar-status-matrix.png` now renders all six `SessionState` values plus an
  offline card in every theme: green PowerOn for running, amber for
  starting/idle/paused, red for crashed, PowerOff for stopped/offline, and
  Geist semantic dots without Aqua rasters. `toolbar-focus-states.png` renders
  rest, hover, focused, pressed and disabled in every theme with each theme's
  own focus-ring and pressed tokens. Both are PIL-drawn contact-sheet
  composites assembled from the exact pinned artwork and theme tokens, not
  rendered application widgets; the mock worker cannot enter starting or
  crashed states, so no live screenshot is claimed for them and keyboard focus
  is not claimed as a live capture either. Real live evidence remains the state
  matrix (playing, paused, idle, stopped-card, toolbar `hover-step`, sidebar
  `sidebar-action-hover`, Actions menu and overflow), the four-theme width
  matrix for disabled controls, and mock tests for focus and inactive-window
  dimming.

## Live menu and shortcut parity

Task 18 requires menu/shortcut/command parity on the real desktop application,
not only a fixture. `tools/capture_shortcut_parity.py` ran the shipped
`lotus-desktop.exe` with `--mcp-stdio`, verified the main window was foreground
before each chord, and sent real keyboard events. All three shortcuts resolved
to the same registry commands the toolbar/menu items invoke:

* Ctrl+I toggled Inspector `false -> true`, confirmed in the saved preference
  file and captured in `ctrl-i-inspector.png`.
* Ctrl+B toggled Sessions `true -> false`, confirmed the same way and captured
  in `ctrl-b-sidebar.png`.
* Ctrl+, opened the real "LOTUS Settings" window (visible title `lotus
  settings`), confirmed by enumerating that process's windows and captured in
  `ctrl-comma-settings.png`; no second Settings window was created.

The Actions pop-down was separately confirmed to open exactly one menu in each
theme (state-matrix `actions-menu.png`), and the overflow submenu dispatches
through the same registry (mock tests). Shortcut parity is therefore measured
live, not inferred from source.

## Intentional differences and unchanged scope

Aqua uses pictorial rasters and labels below; Geist uses the same command IDs
with monochrome symbols and labels beside. Lotus-owned SVG artwork is limited to
Sidebar, Screens and Zoom, where no honest built-in pictogram exists. Step keeps
`PictorialImage::FastForward` because the user explicitly requested it, while
its label and command remain Step. The amber/red power variants are derived only
by re-huing emissive pixels of the pinned green master; see the hashes and
recipe in `docs/46-toolbar-pictogram-artwork.md`.

Unchanged: session supervision, command meanings and shortcuts, confirmation
behaviour, preference panes, the SourceList tree, GPUI, global theme tokens, and
all rollback-only icons. The legacy sidebar at `lotus_window.rs:2099-2330` was
not edited because `silvestris-ui` does not render it. No per-row animation or
timer was added. Native mixed-DPI and macOS caption checks remain unverified on
this Windows host.
