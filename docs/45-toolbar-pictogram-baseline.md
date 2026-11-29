# Toolbar and sidebar pictogram baseline

Task 01 review note for `lotus_toolbar_pictograms_migration_plan.md`. This
record is measurement only; no presentation code was changed to produce it.

## Exact inputs

| Item | Value | Source |
| --- | --- | --- |
| Lotus HEAD | `0c370ef9a53426f5e65e92d55d86271a874bb990` | `git rev-parse HEAD`; remote branch tip matches |
| Silvestris | `018e4ddc38f9d5dd133332d1f70bb5788c645aa4` | `config/pins.toml:39-42`; still the newest inspected ref on `devel/sil-cocoa-fixture` |
| GPUI | `6b720973027999bae402df23d469026f4cced988` | `config/pins.toml:25-31` |
| Rust | `1.98.1-x86_64-pc-windows-gnu` | `config/pins.toml:33-37` |
| Platform | Windows 11, GNU host | `git status`/`rustc -vV` |
| Feature flag | default `silvestris-ui` (+ `wgi`); rollback checked separately | `crates/desktop/Cargo.toml:63-71` |
| Minimum width | 720 logical px | `crates/desktop/src/main.rs:161,172`; `layout.rs:1-6,333` |

The plan's verified revisions were re-fetched before implementation and match
these values, so no reconciliation was needed. No `main` branch source was
audited or edited.

## Current toolbar inventory

`crates/desktop/src/lotus_window/shared_toolbar.rs:13-77` declares nine items:

| Order | Item id | Command | Priority | Glyph |
| --- | --- | --- | --- | --- |
| 1 | `shared-sidebar` | `view.sidebar` | ESSENTIAL (255) | `TemplateImage::Sidebar` |
| 2 | `shared-run` | `session.run.*` | ESSENTIAL | none |
| 3 | `shared-step` | `session.step.*` | SESSION (128) | none |
| 4 | `shared-open` | `file.open` | ESSENTIAL | none |
| 5 | `shared-actions` | Actions `MenuModel` pop-down | ESSENTIAL | `TemplateImage::Action` |
| 6 | `shared-inspector` | `view.inspector` | ESSENTIAL | `TemplateImage::Inspector` |
| 7 | `shared-settings` | `app.settings` | ESSENTIAL | none |
| 8 | `shared-zoom` | `view.zoom.next` | SECONDARY (64) | none |
| 9 | `shared-screens` | `view.screens.next` | SECONDARY | none |

Missing direct buttons: `session.stop.*` and `debug.commands` exist in the
registry (`shared_commands.rs:97-124,188-250`) but have no toolbar item. The
required order is Open, Run/Pause, Stop, Step | Screens, Zoom | Sidebar,
Inspector, Debugger | Actions, Settings; the current array is not that order.

The toolbar is mounted through the standard frame with the framework's own
measured height: `shared_shell.rs:48-60` calls
`toolbar.height(cx)` and passes it to `WindowFrame::toolbar`. Lotus does not
set a fixed bar height. Overflow is currently exercised in
`shared_toolbar.rs:186-268` with a seven-item direct contract and a nine-item
full contract; both are obsolete under the eleven-slot target.

## Baseline defects to remove

* Aqua pictograms are not used: only three items carry 19 px `TemplateImage`
  glyphs, and the framework renders rectangular command controls. The grey
  gradient row observed in captures is a defect, not the target design.
* `shared_source_actions()` in `shared_navigation.rs` uses
  `ButtonStyle::Gradient`, `ControlSize::Small` and 12 px monochrome glyphs in
  every theme, producing a dense button grid in the sidebar.
* No direct Stop or Debugger control, so their registered confirmation and
  inspection-target gating are only reachable through menus and shortcuts.

## Capture matrix

Captures from the existing confirmation run are in `runs/silvestris-after/`
(`aqua-light-main.png`, `aqua-dark-main.png`, `geist-light-main.png`,
`geist-dark-main.png`, plus `geist-light-desktop.json`). They show the
wide-window starting point for the four themes. The new comparison sets
required by Tasks 01 and 17 are recorded in
`docs/47-toolbar-pictogram-acceptance.md` with their exact generation command
and observed control bounds.
