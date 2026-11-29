# Toolbar and session-sidebar pictogram acceptance

Final report for `lotus_toolbar_pictograms_migration_plan.md`. All claims below
were run on Windows 11, GNU host, Rust `1.98.1-x86_64-pc-windows-gnu`.

## Exact revisions

| Item | Revision |
| --- | --- |
| Lotus | `b36467b5bf99f67c1149a7c1823733a50d384ad6` on `migration/silvestris-7085bc9a` |
| Silvestris | `ff4bd648bffb97d21d79685a10c2d0d9d713dc89` on `lotus-toolbar-pictograms` |
| GPUI | `6b720973027999bae402df23d469026f4cced988` |
| Baseline | `0c370ef9a53426f5e65e92d55d86271a874bb990` |

The plan's revisions were re-fetched before implementation and matched. The
Silvestris pin moved twice by explicit, recorded commits; see
`docs/46-toolbar-pictogram-artwork.md`. No user-owned plan document was edited.

## Gates

| Gate | Result |
| --- | --- |
| `cargo fmt --all -- --check` | pass |
| `cargo clippy --locked -p lotus-desktop --all-targets -- -D warnings` | pass |
| `cargo test --locked -p lotus-desktop --lib` | 126 passed, 0 failed, 1 ignored |
| `cargo check --locked -p lotus-desktop` | pass |
| `pwsh scripts/verify-pins.ps1` | pass |
| `pwsh scripts/verify-silvestris.ps1` | pass (at the new exact pin) |
| Silvestris full suite at `ff4bd64…` | all test targets pass |
| `python tests/test_settings_window.py` / `test_window_visible.py` | unchanged from the prior pin; not rerun for this presentation-only delta |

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

`python tools/capture_toolbar_matrix.py <out-dir> target/debug/lotus-desktop.exe`
launches each theme with `--theme`, isolates preferences, resizes in logical
pixels and writes window-only PNGs plus `report.json`.

* Baseline: `runs/toolbar-pictograms-baseline/{aqua-light,aqua-dark,geist-light,geist-dark}/main-{1280,1000,720}.png`
* Final: `runs/toolbar-pictograms-after/{aqua-light,aqua-dark,geist-light,geist-dark}/main-{1280,1000,720}.png`

Reviewed observations:

* Aqua at 1000 and 1280: 32 px full-colour pictograms with labels below, no
  rectangular push-button wall, four visible group gaps, correct order. The
  Sidebar check shows a selected bevel, not a permanent rest-state button.
* Geist at 1000 and 1280: 36 px monochrome strip with 16 px symbols and labels
  beside; no Aqua raster or label-below envelope.
* At 720 both families show the labelled overflow control; remaining direct
  items keep their order. The Debugger label is tight against the overflow
  control in the 720 px Aqua capture; it is not clipped in the mock bounds test
  and is not hidden. This is recorded as a cosmetic observation, not a pass.
* The four-theme touch-up of hover, selected, inactive and playing states is
  covered by the mock tests, not by separate screenshots.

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
